#!/usr/bin/env python3
import argparse
import base64
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
HOME = REPO / "target" / "verify-piluz"
STATE = HOME / "state.json"
PILUZ = REPO / "target" / "debug" / "piluz"
ZMOCK = REPO / "target" / "debug" / "zmock"
BUILD = "cargo build --locked -p app --features scenes -p zmock"
EMAIL = "alice@example.com"
API_KEY = "verifykey0123456789abcdef01234567"
ORGANIZATION = "Piluz Mock"
SELECTORS = ("role", "label", "text", "key", "within")
COMPOSER = {"role": "textbox", "label": "Message"}
TOPIC_NAME = {"role": "textbox", "label": "Topic name"}
EDIT_BOX = {"role": "textbox", "label": "Edit message"}
HELP = {"role": "dialog", "label": "Keyboard shortcuts"}
SETTINGS = {"role": "dialog", "label": "Settings"}
SUPPORTED_SMALL_WINDOWS = ((941, 508), (461, 508))
CONNECTION_TROUBLE = {"key": "connection", "within": "status-bar"}
QUEUED_OFFLINE = "Queued (offline)"
WAIT_FOR_OFFLINE_SECONDS = 20
WAIT_FOR_DELIVERY_SECONDS = 90
WAIT_FOR_CACHE_SECONDS = 10


class InspectError(Exception):
    pass


def fail(message):
    sys.exit(f"piluzctl: {message}")


def load_state():
    if not STATE.exists():
        fail("no instance is up; run `piluzctl.py up` first")
    return json.loads(STATE.read_text())


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def command_of(pid):
    out = subprocess.run(["ps", "-p", str(pid), "-o", "command="], capture_output=True, text=True)
    return out.stdout.strip()


def rpc(state, method, params=None, timeout=30):
    conn = socket.socket(socket.AF_UNIX)
    conn.settimeout(timeout)
    conn.connect(state["socket"])
    request = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    conn.sendall((json.dumps(request) + "\n").encode())
    received = b""
    while not received.endswith(b"\n"):
        chunk = conn.recv(65536)
        if not chunk:
            break
        received += chunk
    conn.close()
    answer = json.loads(received)
    if "error" in answer:
        raise InspectError(f"{method} failed: {answer['error']['message']}")
    return answer["result"]


def draw_frame(state):
    frame = rpc(state, "windows")["windows"][0]["frame"]
    try:
        rpc(state, "wait", {"frame": frame + 1, "timeout": 2})
    except InspectError:
        pass


def selector(args):
    query = {name: getattr(args, name) for name in SELECTORS if getattr(args, name)}
    if args.nth is not None:
        query["nth"] = args.nth
    if not query:
        fail("give at least one of --role --label --text --key --within")
    return query


def find(state, query):
    draw_frame(state)
    return rpc(state, "find", query)


def must_find(state, query):
    result = find(state, query)
    if not result.get("matched"):
        raise InspectError(f"nothing matches {query} ({result.get('total', 0)} candidates)")
    if result.get("ambiguous") and "nth" not in query:
        paths = [c["path"] for c in result["candidates"]]
        raise InspectError(f"{query} is ambiguous, add --within or --nth: {paths}")
    return result["match"]


def tap(state, query):
    x, y, width, height = must_find(state, query)["rect"]
    rpc(state, "input", {"events": [{"type": "tap", "x": x + width / 2, "y": y + height / 2}]})


def type_text(state, text):
    rpc(state, "input", {"events": [{"type": "type", "text": text}]})


def fill(state, query, value):
    for _ in range(5):
        tap(state, query)
        if must_find(state, query)["focused"]:
            break
        time.sleep(0.3)
    else:
        raise InspectError(f"{query} did not take focus")
    type_text(state, value)
    field = must_find(state, query)
    if not field.get("secure") and field.get("text") != value:
        raise InspectError(f"{query} holds {field.get('text')!r}, expected {value!r}")


def wait_for(state, query, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = find(state, query)
        if result.get("matched"):
            return result["match"]
        time.sleep(0.2)
    raise InspectError(f"nothing matched {query} within {timeout}s")


def evidence_path(state, name, suffix):
    return str(Path(state["evidence"]) / f"{name}{suffix}")


def free_port():
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    return port


def server_get(state, path):
    token = base64.b64encode(f"{EMAIL}:{API_KEY}".encode()).decode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{state['port']}{path}", headers={"Authorization": f"Basic {token}"}
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.load(response)


def newest_source_mtime():
    newest = 0.0
    for root in ("crates", "tools"):
        for directory, _, files in os.walk(REPO / root):
            for name in files:
                if name.endswith(".rs"):
                    newest = max(newest, os.path.getmtime(os.path.join(directory, name)))
    return newest


def start_zmock(run_dir, port):
    return subprocess.Popen(
        [str(ZMOCK), "serve", "--addr", f"127.0.0.1:{port}", "--username", EMAIL,
         "--password", "unused-by-api-key-sign-in", "--api-key", API_KEY],
        stdout=open(Path(run_dir) / "zmock.log", "a"), stderr=subprocess.STDOUT,
        start_new_session=True,
    )


def stop_server(state):
    stop(state["zmock_pid"], f"127.0.0.1:{state['port']}")


def restart_server(state):
    state["zmock_pid"] = start_zmock(state["run_dir"], state["port"]).pid
    STATE.write_text(json.dumps(state, indent=2))
    wait_for_server(state)


def wait_for_server(state):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            server_get(state, "/api/v1/server_settings")
            return
        except OSError:
            time.sleep(0.2)
    raise InspectError("zmock did not answer within 10s of its start")


def start(settings=None):
    if STATE.exists():
        fail("an instance is already recorded; run `piluzctl.py down` first")
    for binary in (PILUZ, ZMOCK):
        if not binary.exists():
            fail(f"{binary} is missing; run `{BUILD}` in {REPO}")
    run_id = time.strftime("%Y%m%d-%H%M%S")
    run_dir = Path(tempfile.mkdtemp(prefix="piluz-verify-"))
    evidence = HOME / "evidence" / run_id
    evidence.mkdir(parents=True)
    port = free_port()
    if settings is not None:
        (run_dir / "data").mkdir()
        (run_dir / "data" / "settings.json").write_text(json.dumps(settings))
    zmock = start_zmock(run_dir, port)
    env = dict(os.environ, RUNE_CREDENTIALS="memory", PILUZ_DATA_DIR=str(run_dir / "data"),
               PILUZ_LOG="debug")
    piluz = subprocess.Popen(
        [str(PILUZ), "--inspect-socket", str(run_dir / "inspect.sock"), "--inspect-background"],
        stdout=open(run_dir / "piluz.log", "w"), stderr=subprocess.STDOUT, env=env,
        start_new_session=True,
    )
    state = {"run_id": run_id, "run_dir": str(run_dir), "socket": str(run_dir / "inspect.sock"),
             "port": port, "zmock_pid": zmock.pid, "piluz_pid": piluz.pid,
             "evidence": str(evidence)}
    STATE.write_text(json.dumps(state, indent=2))
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if piluz.poll() is not None:
            log = (run_dir / "piluz.log").read_text()[-800:]
            stop_instance()
            fail("piluz exited at once; another unbundled Piluz may hold the single-instance "
                 f"socket. Log tail:\n{log}")
        if Path(state["socket"]).exists():
            try:
                wait_for(state, {"key": "login-card"}, 10)
                break
            except (OSError, InspectError):
                time.sleep(0.3)
        time.sleep(0.2)
    else:
        stop_instance()
        fail("the sign-in screen did not appear within 30s")
    try:
        wait_for_server(state)
    except InspectError as err:
        stop_instance()
        fail(str(err))
    return state


def cmd_up(args):
    print(json.dumps(start(), indent=2))
    print("ready: the sign-in screen is showing")


def cmd_doctor(args):
    state = load_state()
    problems = []
    for name in ("piluz_pid", "zmock_pid"):
        if not alive(state[name]):
            problems.append(f"{name} {state[name]} is not running")
    if state["socket"] not in command_of(state["piluz_pid"]):
        problems.append("piluz_pid no longer belongs to this run")
    try:
        hello = rpc(state, "hello", timeout=5)
        print(f"inspect: {hello['protocol']} v{hello['version']}, rune {hello['runeRev']}, "
              f"background-locked {hello['backgroundLocked']}")
    except (OSError, InspectError) as err:
        problems.append(f"inspect socket does not answer: {err}")
    try:
        settings = server_get(state, "/api/v1/server_settings")
        print(f"zmock: {settings['realm_name']} at port {state['port']}, "
              f"feature level {settings['zulip_feature_level']}")
    except OSError as err:
        problems.append(f"zmock does not answer: {err}")
    version = subprocess.run([str(PILUZ), "--version"], capture_output=True, text=True)
    print(f"binary: {version.stdout.strip()}")
    if newest_source_mtime() > os.path.getmtime(PILUZ):
        problems.append(f"target/debug/piluz is older than the sources; run `{BUILD}`, "
                        "then `down` and `up`")
    print(f"data dir: {state['run_dir']}/data (disposable)")
    print(f"evidence: {state['evidence']}")
    if problems:
        fail("not worth driving:\n- " + "\n- ".join(problems))
    print("ok: this instance is worth driving")


def sign_in(state):
    fill(state, {"role": "textbox", "label": "Server URL"}, f"http://127.0.0.1:{state['port']}")
    fill(state, {"role": "textbox", "label": "Email"}, EMAIL)
    fill(state, {"key": "input", "within": "api-key"}, API_KEY)
    tap(state, {"role": "button", "label": "Sign in"})
    wait_for(state, {"key": "org-name", "text": ORGANIZATION}, 20)
    wait_for(state, {"role": "textbox", "label": "Message"}, 20)


def cmd_signin(args):
    sign_in(load_state())
    print(f"signed in to {ORGANIZATION} as {EMAIL}")


def cmd_find(args):
    print(json.dumps(find(load_state(), selector(args)), indent=2))


def cmd_tap(args):
    tap(load_state(), selector(args))


def cmd_fill(args):
    fill(load_state(), selector(args), args.value)


def cmd_type(args):
    type_text(load_state(), args.value)


def cmd_key(args):
    event = {"type": "key", "name": args.name}
    for modifier in ("cmd", "shift", "alt", "ctrl"):
        if getattr(args, modifier):
            event[modifier] = True
    rpc(load_state(), "input", {"events": [event]})


def cmd_wait(args):
    match = wait_for(load_state(), selector(args), args.timeout)
    print(match["path"])


def snap(state, name):
    return rpc(state, "snap", {"path": evidence_path(state, name, ".png")})["path"]


def cmd_snap(args):
    print(snap(load_state(), args.name))


def cmd_tree(args):
    state = load_state()
    lines = []
    draw_frame(state)
    for element in rpc(state, "tree")["tree"]["elements"]:
        shown = element.get("label") or element.get("text")
        if shown or element.get("role") in ("button", "textbox", "dialog", "heading"):
            lines.append(f"{element['path']} | {element.get('role')} | {shown or ''}")
    path = evidence_path(state, args.name, ".tree.txt")
    Path(path).write_text("\n".join(lines) + "\n")
    print(path)


def server_messages(state, name):
    answer = server_get(
        state, "/api/v1/messages?anchor=newest&num_before=20&num_after=0&narrow=%5B%5D")
    rows = [{"id": m["id"], "topic": m.get("subject"), "content": m["content"]}
            for m in answer["messages"]]
    path = evidence_path(state, name, ".server.json")
    Path(path).write_text(json.dumps(rows, indent=2) + "\n")
    return rows, path


def cmd_server_messages(args):
    rows, path = server_messages(load_state(), args.name)
    print(json.dumps(rows, indent=2))
    print(path)


def cmd_server(args):
    state = load_state()
    if args.action == "stop":
        stop_server(state)
        print("zmock stopped; the app goes offline within a few seconds")
    else:
        restart_server(state)
        print("zmock is back on the same port with its seed data only")


def cmd_call(args):
    print(json.dumps(rpc(load_state(), args.method, json.loads(args.params)), indent=2))


def stop(pid, marker):
    if not alive(pid) or marker not in command_of(pid):
        return
    os.kill(pid, signal.SIGTERM)
    for _ in range(25):
        if not alive(pid):
            return
        time.sleep(0.2)
    os.kill(pid, signal.SIGKILL)


def stop_instance():
    state = load_state()
    if alive(state["piluz_pid"]) and state["socket"] in command_of(state["piluz_pid"]):
        try:
            rpc(state, "quit", {"confirm": True}, timeout=5)
            time.sleep(1)
        except (OSError, InspectError):
            pass
    stop(state["piluz_pid"], state["socket"])
    stop_server(state)
    run_dir = Path(state["run_dir"])
    for log in ("piluz.log", "zmock.log"):
        if (run_dir / log).exists():
            shutil.copy(run_dir / log, Path(state["evidence"]) / log)
    shutil.rmtree(run_dir, ignore_errors=True)
    STATE.unlink()
    return state


def cmd_down(args):
    print(f"down; evidence kept in {stop_instance()['evidence']}")


def expect(condition, message):
    if not condition:
        raise InspectError(message)


def press(state, name, **modifiers):
    rpc(state, "input", {"events": [{"type": "key", "name": name, **modifiers}]})


def wait_gone(state, query, timeout=5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not find(state, query).get("matched"):
            return
        time.sleep(0.2)
    raise InspectError(f"{query} is still showing after {timeout}s")


def tap_until_gone(state, query, attempts=3):
    for _ in range(attempts):
        tap(state, query)
        try:
            return wait_gone(state, query, 2)
        except InspectError:
            pass
    raise InspectError(f"{query} is still showing after {attempts} taps")


def open_welcome(state, attempts=3):
    heading = {"key": "heading", "within": "conversation-header", "label": "welcome"}
    for _ in range(attempts):
        tap(state, {"within": "sidebar-lists", "role": "button", "label": "welcome"})
        try:
            return wait_for(state, heading, 3)
        except InspectError:
            pass
    raise InspectError(f"welcome did not open after {attempts} taps")


def open_topic(state):
    label = must_find(state, {"key": "heading", "within": "conversation-header"})["label"]
    return label.split(" › ", 1)[1]


def composer_text(state):
    return must_find(state, COMPOSER)["text"]


def check_signin(state):
    sign_in(state)
    wait_for(state, {"key": "heading", "within": "conversation-header", "label": "#general"}, 10)
    wait_for(state, {"role": "button", "label": "Mock Friend", "within": "sidebar-lists"}, 10)
    snap(state, "check-signin")
    return f"signed in to {ORGANIZATION}; #general and Mock Friend are listed"


def check_send(state):
    topic = open_topic(state)
    text = f"verify send {time.strftime('%H%M%S')}"
    fill(state, COMPOSER, text)
    snap(state, "check-send-before")
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": text}, 10)
    expect(composer_text(state) == "", "the composer still holds text after the send chord")
    rows, _ = server_messages(state, "check-send-chord")
    expect(rows[-1]["content"] == f"<p>{text}</p>" and rows[-1]["topic"] == topic,
           f"the server's newest message is {rows[-1]}, expected {text!r} in {topic!r}")
    fill(state, COMPOSER, "line one")
    press(state, "Enter")
    type_text(state, "line two")
    expect(composer_text(state) == "line one\nline two",
           f"Enter did not add a line: the composer holds {composer_text(state)!r}")
    unsent, _ = server_messages(state, "check-send-enter")
    expect(len(unsent) == len(rows), "Enter alone sent a message")
    tap(state, {"role": "button", "label": "Send"})
    wait_for(state, {"within": "messages", "text": "line two"}, 10)
    sent, _ = server_messages(state, "check-send-button")
    expect(len(sent) == len(rows) + 1, "the Send button did not send exactly one message")
    snap(state, "check-send-after")
    return "send chord, Send button, and Enter adding a line; the server holds both messages"


def open_edit_box(state, message):
    tap(state, {"key": "edit", "role": "button", "within": f"m{message}"})
    wait_for(state, EDIT_BOX, 10)
    tap(state, EDIT_BOX)
    press(state, "End")


def set_enter_adds_line_in_edits(state, wanted):
    tap(state, {"key": "open-settings"})
    tap(state, {"role": "tab", "label": "Messages"})
    tap(state, {"key": "settings-edit-newline"})
    snap(state, f"check-edit-settings-{'on' if wanted else 'off'}")
    tap(state, {"key": "settings-close"})
    wait_gone(state, {"key": "settings-body"})
    saved = json.loads((Path(state["run_dir"]) / "data" / "settings.json").read_text())
    expect(saved["edit_enter_adds_line"] is wanted,
           f"settings.json has edit_enter_adds_line {saved['edit_enter_adds_line']}")


def check_edit(state):
    text = f"verify edit {time.strftime('%H%M%S')}"
    fill(state, COMPOSER, text)
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": text}, 10)
    rows, _ = server_messages(state, "check-edit-sent")
    message = rows[-1]["id"]

    def on_server(name):
        rows, _ = server_messages(state, name)
        return next(row["content"] for row in rows if row["id"] == message)

    open_edit_box(state, message)
    type_text(state, " saved by Enter")
    press(state, "Enter")
    wait_gone(state, EDIT_BOX)
    saved = on_server("check-edit-enter-saves")
    expect("saved by Enter" in saved, f"Enter did not save the edit: the server holds {saved!r}")

    set_enter_adds_line_in_edits(state, True)
    open_edit_box(state, message)
    press(state, "Enter")
    type_text(state, "second line")
    snap(state, "check-edit-two-lines")
    typed = must_find(state, EDIT_BOX)["text"]
    expect(typed.endswith("saved by Enter\nsecond line"),
           f"Enter did not add a line: the edit box holds {typed!r}")
    expect("second line" not in on_server("check-edit-enter-adds-line"), "Enter saved the edit")
    press(state, "Enter", cmd=True)
    wait_gone(state, EDIT_BOX)
    saved = on_server("check-edit-chord-saves")
    expect("second line" in saved, f"the chord did not save the edit: the server holds {saved!r}")
    set_enter_adds_line_in_edits(state, False)
    return "Enter saves an edit, or adds a line once Settings says so and the chord saves"


def write_new_topic(state, topic, text):
    tap(state, {"role": "button", "label": "Channel actions, #general"})
    wait_for(state, {"role": "menuitem", "label": "New topic, #general"}, 5)
    tap(state, {"role": "menuitem", "label": "New topic, #general"})
    wait_for(state, TOPIC_NAME, 5)
    fill(state, TOPIC_NAME, topic)
    fill(state, COMPOSER, text)


def check_new_topic(state):
    topic = f"verify topic {time.strftime('%H%M%S')}"
    text = f"first message of {topic}"
    write_new_topic(state, topic, text)
    snap(state, "check-new-topic-before")
    tap(state, {"role": "button", "label": "Send"})
    wait_for(state, {"key": "heading", "within": "conversation-header", "label": topic}, 10)
    wait_for(state, {"within": "messages", "text": text}, 10)
    wait_for(state, {"within": "sidebar-lists", "role": "button", "label": topic}, 10)
    wait_gone(state, TOPIC_NAME)
    rows, _ = server_messages(state, "check-new-topic")
    expect(rows[-1]["topic"] == topic, f"the server's newest message is in {rows[-1]['topic']!r}")
    snap(state, "check-new-topic-after")
    return f"{topic!r} opened with its message, is in the sidebar and on the server"


def pick_in_message_menu(state, message, item):
    tap(state, {"key": f"message-menu-{message}"})
    wait_for(state, {"key": item, "within": "message-menu"}, 5)
    tap(state, {"key": item, "within": "message-menu"})


def check_message_menu(state):
    open_welcome(state)
    rows, _ = server_messages(state, "check-message-menu-before")
    message = next(row["id"] for row in reversed(rows) if row["content"] == "<p>third</p>")

    def on_server():
        answer = server_get(
            state, "/api/v1/messages?anchor=newest&num_before=20&num_after=0&narrow=%5B%5D")
        return next(m for m in answer["messages"] if m["id"] == message)

    def wait_on_server(holds, failure):
        deadline = time.monotonic() + 5
        while not holds(on_server()):
            expect(time.monotonic() < deadline, failure)
            time.sleep(0.2)

    pick_in_message_menu(state, message, "react-tada")
    wait_on_server(lambda m: any(r["emoji_name"] == "tada" for r in m["reactions"]),
                   "the server has no reaction")
    tap(state, {"key": "mark-read", "within": "conversation-header"})
    wait_on_server(lambda m: "read" in m["flags"], "Mark read did not reach the server")
    pick_in_message_menu(state, message, "mark-unread")
    wait_on_server(lambda m: "read" not in m["flags"], "the server still has the message as read")

    tap(state, {"key": f"message-menu-{message}"})
    wait_for(state, {"key": "remind", "within": "message-menu"}, 5)
    snap(state, "check-message-menu-open")
    tap(state, {"key": "remind", "within": "message-menu"})
    wait_for(state, {"key": "remind-1-hour"}, 5)
    snap(state, "check-message-menu-times")
    asked = time.time()
    tap(state, {"key": "remind-1-hour"})
    wait_for(state, {"key": "reminder-set"}, 10)
    snap(state, "check-message-menu-reminder")
    reminders = server_get(state, "/api/v1/reminders")["reminders"]
    expect(len(reminders) == 1 and reminders[0]["reminder_target_message_id"] == message
           and abs(reminders[0]["scheduled_delivery_timestamp"] - asked - 3600) < 30,
           f"the server holds the reminders {reminders}")
    tap(state, {"key": "dismiss", "within": "reminder-set"})
    wait_gone(state, {"key": "reminder-set"})

    pick_in_message_menu(state, message, "forward")
    wait_for(state, {"key": "forward-search"}, 5)
    type_text(state, "Mock Friend")
    wait_for(state, {"key": "forward-to-0", "label": "Mock Friend"}, 5)
    snap(state, "check-message-menu-forward")
    press(state, "Enter")
    wait_gone(state, {"key": "forward-search"})
    wait_for(state, COMPOSER, 5)
    draft = composer_text(state)
    expect("[said](" in draft and f"/near/{message})" in draft and "third" in draft,
           f"the composer holds {draft!r}")
    snap(state, "check-message-menu-forwarded")
    after, _ = server_messages(state, "check-message-menu-after")
    expect(len(after) == len(rows), "forwarding sent a message by itself")
    open_welcome(state)
    return "a reaction, unread, and a reminder reached the server; forwarding only wrote a Draft"


def open_help(state):
    press(state, "?")
    return wait_for(state, HELP, 5)


def check_help(state):
    tap(state, {"key": "heading", "within": "conversation-header"})
    closers = {
        "q": lambda: press(state, "q"),
        "Q without Shift (Caps Lock)": lambda: press(state, "Q"),
        "Escape": lambda: press(state, "Escape"),
        "the Close button": lambda: tap(state, {"role": "button", "label": "Close shortcuts"}),
    }
    for name, close in closers.items():
        open_help(state)
        close()
        try:
            wait_gone(state, HELP)
        except InspectError:
            press(state, "Escape")
            raise InspectError(f"{name} did not close the shortcuts help")
    open_help(state)
    press(state, "Q", shift=True)
    time.sleep(0.5)
    expect(find(state, HELP).get("matched"), "Shift+Q closed the shortcuts help")
    press(state, "Escape")
    wait_gone(state, HELP)
    open_help(state)
    press(state, ",", cmd=True)
    wait_for(state, SETTINGS, 5)
    wait_gone(state, HELP)
    press(state, "Escape")
    wait_gone(state, SETTINGS)
    tap(state, COMPOSER)
    before = composer_text(state)
    press(state, ",", cmd=True)
    wait_for(state, SETTINGS, 5)
    snap(state, "check-help-settings-chord")
    press(state, "Escape")
    wait_gone(state, SETTINGS)
    expect(composer_text(state) == before, "the Settings chord typed into the composer")
    tap(state, {"key": "heading", "within": "conversation-header"})
    try:
        for width, height in SUPPORTED_SMALL_WINDOWS:
            rpc(state, "window.resize", {"width": width, "height": height})
            x, y, card_width, card_height = open_help(state)["rect"]
            snap(state, f"check-help-{width}x{height}")
            press(state, "Escape")
            wait_gone(state, HELP)
            expect(x >= 0 and y >= 0 and x + card_width <= width and y + card_height <= height,
                   f"the shortcuts help is cut in a {width}x{height} window: "
                   f"rect {[x, y, card_width, card_height]}")
    finally:
        rpc(state, "window.resize", {"width": 1024, "height": 680})
    return "opens with ?, closes four ways, Shift+Q keeps it, fits 941x508 and 461x508; the Settings chord works"


def check_quick_keys(state):
    open_welcome(state)
    snap(state, "check-quick-keys-new-messages")
    text = f"quick keys {time.strftime('%H%M%S')}"
    fill(state, COMPOSER, text)
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": text}, 10)
    press(state, "Up")
    wait_for(state, EDIT_BOX, 5)
    snap(state, "check-quick-keys-edit-last")
    press(state, "Escape")
    wait_gone(state, EDIT_BOX)

    tap(state, {"key": "heading", "within": "conversation-header"})
    press(state, "k")
    press(state, "s")

    def starred():
        answer = server_get(
            state, "/api/v1/messages?anchor=newest&num_before=20&num_after=0&narrow=%5B%5D")
        return [m["id"] for m in answer["messages"] if "starred" in m["flags"]]

    deadline = time.monotonic() + 5
    while not starred():
        expect(time.monotonic() < deadline, "the server has no starred message after s")
        time.sleep(0.2)
    press(state, "+")
    wait_for(state, {"key": "emoji-picker"}, 5)
    snap(state, "check-quick-keys-react")
    press(state, "Escape")
    wait_gone(state, {"key": "emoji-picker"})

    width = must_find(state, {"key": "open-settings"})["rect"][2]
    press(state, "=", cmd=True)
    time.sleep(0.5)
    larger = must_find(state, {"key": "open-settings"})["rect"][2]
    press(state, "0", cmd=True)
    time.sleep(0.5)
    reset = must_find(state, {"key": "open-settings"})["rect"][2]
    expect(larger > width and abs(reset - width) < 0.1,
           f"the font size chords drew {width}, {larger}, {reset}")

    press(state, "k", cmd=True)
    wait_for(state, {"key": "forward-search"}, 5)
    type_text(state, "Mock Friend")
    wait_for(state, {"key": "forward-to-0", "label": "Mock Friend"}, 5)
    snap(state, "check-quick-keys-jump")
    press(state, "Enter")
    wait_gone(state, {"key": "forward-search"})
    direct_message = {"role": "heading", "label": "Mock Friend"}
    wait_for(state, direct_message, 5)
    open_welcome(state)
    tap(state, {"key": "sender", "role": "button", "label": "Mock Friend", "nth": 0})
    wait_for(state, direct_message, 5)
    open_welcome(state)
    return "edit last, star, react, font size and jump work by key, and a sender opens their messages"


def check_settings(_state):
    catalogs = REPO / "crates" / "zui" / "i18n" / "app"
    english = json.loads((catalogs / "en.json").read_text())
    spanish = json.loads((catalogs / "es.json").read_text())
    title_key = next(key for key, value in english.items() if value == "Add an Organization")
    state = start({"notifications_muted": True, "locale": "es", "sidebar_width": 300.5,
                   "dm_list_width": 205})
    try:
        title = must_find(state, {"key": "title", "within": "login-card"})["text"]
        snap(state, "check-settings")
        log = (Path(state["run_dir"]) / "piluz.log").read_text()
    finally:
        stop_instance()
    expect(title == spanish[title_key],
           f"the saved language was lost: the sign-in title is {title!r}")
    warned = [line for line in log.splitlines()
              if "a saved setting is not valid" in line and "sidebar_width" in line]
    expect(warned, "no warn names sidebar_width as the invalid setting")
    expect("300.5" in warned[0], f"the warn does not show the value received: {warned[0]}")
    return "an invalid sidebar_width kept the saved language and logged a warn with the value"


def check_offline(state):
    stamp = time.strftime("%H%M%S")
    first, second = f"offline first {stamp}", f"offline second {stamp}"
    topic, third = f"offline topic {stamp}", f"offline third {stamp}"
    marked_topic = {"within": "sidebar-lists", "role": "button", "label": f"{topic}, not sent"}
    queued = {"within": "messages", "text": QUEUED_OFFLINE, "nth": 0}
    cancel_second = {"role": "button", "label": f"Cancel, {second}"}
    open_welcome(state)
    expect(not find(state, CONNECTION_TROUBLE).get("matched"),
           "the status bar reports connection trouble before the server was stopped")
    stop_server(state)
    try:
        wait_for(state, CONNECTION_TROUBLE, WAIT_FOR_OFFLINE_SECONDS)
        for text in (first, second):
            fill(state, COMPOSER, text)
            press(state, "Enter", cmd=True)
            wait_for(state, {"within": "messages", "text": text}, 10)
            expect(composer_text(state) == "",
                   f"the composer still holds {composer_text(state)!r} after {text!r} was submitted")
        wait_for(state, queued, WAIT_FOR_OFFLINE_SECONDS)
        snap(state, "check-offline-queued")
        tap_until_gone(state, cancel_second)
        expect(composer_text(state) == second,
               f"Cancel left {composer_text(state)!r} in the composer, expected {second!r}")
        tap(state, COMPOSER)
        press(state, "Enter", cmd=True)
        wait_for(state, cancel_second, 10)
        write_new_topic(state, topic, third)
        press(state, "Enter", cmd=True)
        wait_for(state, {"key": "heading", "within": "conversation-header", "label": topic}, 10)
        open_welcome(state)
        wait_for(state, marked_topic, 5)
        snap(state, "check-offline-new-topic")
    finally:
        restart_server(state)
    wait_gone(state, {"within": "messages", "role": "button", "label": f"Cancel, {first}"},
              WAIT_FOR_DELIVERY_SECONDS)
    wait_gone(state, cancel_second, WAIT_FOR_DELIVERY_SECONDS)
    wait_gone(state, marked_topic, WAIT_FOR_DELIVERY_SECONDS)
    must_find(state, {"within": "sidebar-lists", "role": "button", "label": topic})
    for text in (first, second):
        wait_for(state, {"within": "messages", "text": text}, 10)
    after, _ = server_messages(state, "check-offline-after")
    arrived = [row["content"] for row in after if stamp in row["content"]]
    expect(arrived == [f"<p>{text}</p>" for text in (first, second, third)],
           f"the restarted server holds {arrived}, expected the three messages once each, in order")
    snap(state, "check-offline-delivered")
    return ("messages written offline were queued, Cancel returned one to the composer, a new Topic "
            "was marked in the sidebar, and after the reconnect the server holds each once, in order")


def ask_mcp(state, tool, **arguments):
    version = {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}
    request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": tool, "arguments": arguments, "_meta": version}}
    answer = subprocess.run(
        [str(PILUZ), "--mcp"], input=json.dumps(request) + "\n", capture_output=True, text=True,
        env=dict(os.environ, PILUZ_DATA_DIR=str(Path(state["run_dir"]) / "data")), timeout=20)
    result = json.loads(answer.stdout)["result"]
    text = result["content"][0]["text"]
    expect(not result["isError"], f"{tool} failed: {text}")
    return text


def check_agent_send(state):
    text = f"verify agent send {time.strftime('%H%M%S')}"
    open_welcome(state)
    fill(state, COMPOSER, "still typing")
    found = json.loads(ask_mcp(state, "find_conversations", query="general welcome"))
    ask_mcp(state, "send_message", conversation=found["conversations"][0]["conversation"], text=text)
    wait_for(state, {"within": "messages", "text": text}, 10)
    snap(state, "check-agent-send")
    rows, _ = server_messages(state, "check-agent-send")
    expect(sum(text in row["content"] for row in rows) == 1, "the message was not sent once")
    expect(composer_text(state) == "still typing", f"the composer holds {composer_text(state)!r}")
    tap(state, COMPOSER)
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": "still typing"}, 10)
    return "`piluz --mcp` sent a message once and left the typed text alone"


def check_agent_draft(state):
    text = f"verify agent draft {time.strftime('%H%M%S')}"
    open_welcome(state)
    fill(state, COMPOSER, "typed first")
    links, deadline = [], time.monotonic() + WAIT_FOR_CACHE_SECONDS
    while not links and time.monotonic() < deadline:
        found = json.loads(ask_mcp(state, "find_conversations", query="general welcome"))
        links = [one["conversation"] for one in found["conversations"]]
    expect(len(links) == 1, f"find_conversations returned {found}")
    ask_mcp(state, "save_draft", conversation=links[0], text=text)
    both = f"typed first\n\n{text}"
    deadline = time.monotonic() + 10
    while composer_text(state) != both and time.monotonic() < deadline:
        time.sleep(0.2)
    expect(composer_text(state) == both,
           f"the composer holds {composer_text(state)!r}, expected {both!r}")
    snap(state, "check-agent-draft")
    rows, _ = server_messages(state, "check-agent-draft-waiting")
    expect(not any(text in row["content"] for row in rows), "the Draft was sent without the user")
    tap(state, COMPOSER)
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": text}, 10)
    rows, _ = server_messages(state, "check-agent-draft-sent")
    expect(sum(text in row["content"] for row in rows) == 1, "the Draft was not sent once")
    topic, text = f"drafts {text[-6:]}", f"{text} in a new Topic"
    ask_mcp(state, "save_draft", conversation=links[0], text=text, topic=topic)
    wait_for(state, {"key": "view-drafts"}, 10)
    tap(state, {"key": "view-drafts"})
    waiting = {"role": "button", "label": f"#general › {topic}, {text}"}
    wait_for(state, waiting, 10)
    snap(state, "check-agent-draft-list")
    tap(state, waiting)
    wait_for(state, COMPOSER, 10)
    expect(composer_text(state) == text, f"the composer holds {composer_text(state)!r}")
    press(state, "Enter", cmd=True)
    wait_for(state, {"within": "messages", "text": text}, 10)
    return ("a Draft from `piluz --mcp` went below typed text and left only when the user sent it, and "
            "one for a new Topic was found under Drafts")


CHECKS = {"settings": check_settings, "signin": check_signin, "send": check_send, "edit": check_edit,
          "message-menu": check_message_menu, "new-topic": check_new_topic, "help": check_help,
          "quick-keys": check_quick_keys, "agent-draft": check_agent_draft,
          "agent-send": check_agent_send,
          "offline": check_offline}


def run_check(name, state):
    try:
        print(f"PASS {name}: {CHECKS[name](state)}")
        return True
    except InspectError as err:
        print(f"FAIL {name}: {err}")
        return False


def cmd_check(args):
    if args.name != "all":
        state = None if args.name == "settings" else load_state()
        sys.exit(0 if run_check(args.name, state) else 1)
    results = [run_check("settings", None)]
    state = start()
    try:
        signed_in = run_check("signin", state)
        results.append(signed_in)
        for name in [name for name in CHECKS if name not in ("settings", "signin")]:
            results.append(signed_in and run_check(name, state))
    finally:
        evidence = stop_instance()["evidence"]
    print(f"{results.count(True)} of {len(results)} checks passed; evidence in {evidence}")
    sys.exit(0 if all(results) else 1)


def add_selector(parser):
    for name in SELECTORS:
        parser.add_argument(f"--{name}")
    parser.add_argument("--nth", type=int)


def main():
    parser = argparse.ArgumentParser(
        description="Launch Piluz against the zmock Zulip server and drive it over Rune's "
                    "inspect socket.")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("up", help="start zmock and Piluz with a disposable data dir")
    commands.add_parser("doctor", help="read-only check that the instance is worth driving")
    commands.add_parser("signin", help="sign in through the form with email and API key")
    add_selector(commands.add_parser("find", help="print the elements a selector matches"))
    add_selector(commands.add_parser("tap", help="click the centre of the matched element"))
    fill_parser = commands.add_parser("fill", help="focus a text field and type into it")
    add_selector(fill_parser)
    fill_parser.add_argument("value")
    commands.add_parser("type", help="type into the focused field").add_argument("value")
    key_parser = commands.add_parser("key", help="press a key, such as Enter, Escape, ? or q")
    key_parser.add_argument("name")
    for modifier in ("cmd", "shift", "alt", "ctrl"):
        key_parser.add_argument(f"--{modifier}", action="store_true")
    wait_parser = commands.add_parser("wait", help="poll until a selector matches")
    add_selector(wait_parser)
    wait_parser.add_argument("--timeout", type=float, default=10)
    commands.add_parser("snap", help="save a PNG of the window").add_argument("name")
    commands.add_parser("tree", help="save the labelled elements").add_argument("name")
    commands.add_parser(
        "server-messages", help="save what zmock holds, read over its API").add_argument("name")
    commands.add_parser(
        "server", help="stop zmock to take the app offline, or start it again on the same port"
    ).add_argument("action", choices=["stop", "start"])
    call_parser = commands.add_parser("call", help="send a raw rune-inspect method")
    call_parser.add_argument("method")
    call_parser.add_argument("params", nargs="?", default="{}")
    commands.add_parser("down", help="stop what `up` started and keep the evidence")
    commands.add_parser(
        "check", help="run a scripted pass/fail check; `all` starts and stops its own instance"
    ).add_argument("name", choices=[*CHECKS, "all"])
    args = parser.parse_args()
    try:
        globals()[f"cmd_{args.command.replace('-', '_')}"](args)
    except InspectError as err:
        fail(err)


if __name__ == "__main__":
    main()
