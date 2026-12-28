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


def cmd_up(args):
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
    zmock = subprocess.Popen(
        [str(ZMOCK), "serve", "--addr", f"127.0.0.1:{port}", "--username", EMAIL,
         "--password", "unused-by-api-key-sign-in", "--api-key", API_KEY],
        stdout=open(run_dir / "zmock.log", "w"), stderr=subprocess.STDOUT, start_new_session=True,
    )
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
            cmd_down(args)
            fail("piluz exited at once; another unbundled Piluz may hold the single-instance "
                 f"socket. Log tail:\n{log}")
        if Path(state["socket"]).exists():
            try:
                wait_for(state, {"role": "textbox", "label": "Server URL"}, 10)
                break
            except (OSError, InspectError):
                time.sleep(0.3)
        time.sleep(0.2)
    else:
        cmd_down(args)
        fail("the sign-in screen did not appear within 30s")
    print(json.dumps(state, indent=2))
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


def cmd_signin(args):
    state = load_state()
    fill(state, {"role": "textbox", "label": "Server URL"}, f"http://127.0.0.1:{state['port']}")
    fill(state, {"role": "textbox", "label": "Email"}, EMAIL)
    fill(state, {"key": "input", "within": "api-key"}, API_KEY)
    tap(state, {"role": "button", "label": "Sign in"})
    wait_for(state, {"key": "org-name", "text": ORGANIZATION}, 20)
    wait_for(state, {"role": "textbox", "label": "Message"}, 20)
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


def cmd_snap(args):
    state = load_state()
    result = rpc(state, "snap", {"path": evidence_path(state, args.name, ".png")})
    print(result["path"])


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


def cmd_server_messages(args):
    state = load_state()
    answer = server_get(
        state, "/api/v1/messages?anchor=newest&num_before=20&num_after=0&narrow=%5B%5D")
    rows = [{"id": m["id"], "topic": m.get("subject"), "sender": m.get("sender_email"),
             "content": m["content"]} for m in answer["messages"]]
    path = evidence_path(state, args.name, ".server.json")
    Path(path).write_text(json.dumps(rows, indent=2) + "\n")
    print(json.dumps(rows, indent=2))
    print(path)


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


def cmd_down(args):
    state = load_state()
    if alive(state["piluz_pid"]) and state["socket"] in command_of(state["piluz_pid"]):
        try:
            rpc(state, "quit", {"confirm": True}, timeout=5)
            time.sleep(1)
        except (OSError, InspectError):
            pass
    stop(state["piluz_pid"], state["socket"])
    stop(state["zmock_pid"], f"127.0.0.1:{state['port']}")
    run_dir = Path(state["run_dir"])
    for log in ("piluz.log", "zmock.log"):
        if (run_dir / log).exists():
            shutil.copy(run_dir / log, Path(state["evidence"]) / log)
    shutil.rmtree(run_dir, ignore_errors=True)
    STATE.unlink()
    print(f"down; evidence kept in {state['evidence']}")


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
    call_parser = commands.add_parser("call", help="send a raw rune-inspect method")
    call_parser.add_argument("method")
    call_parser.add_argument("params", nargs="?", default="{}")
    commands.add_parser("down", help="stop what `up` started and keep the evidence")
    args = parser.parse_args()
    try:
        globals()[f"cmd_{args.command.replace('-', '_')}"](args)
    except InspectError as err:
        fail(err)


if __name__ == "__main__":
    main()
