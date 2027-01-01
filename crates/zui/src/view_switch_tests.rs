//! The frames right after a switch show the new view and nothing of the old one. Rune fades every
//! element in and out by default, which drew both views through each other, and a build without
//! Rune's `layer-effects` drew the emoji atlas wherever such a fade began (Gap 26 in
//! `docs/rune-gaps.md`).

use rune::render::instance::Kind;
use rune::render::{Gpu, Offscreen, Renderer};
use rune::{Color, Cx, El, Env, Runtime, TextStyle, col, el, row, text};
use zmodel::{AccountState, ActiveView, AppState, ChannelId, ConversationKey, ModelInput, reduce};

use crate::PiluzViewState;
use crate::demo::demo_dm_inbox_app_state;
use crate::scroll_tests::messages;
use crate::tests::{frames, runtime, settle};

/// The app's half of a click: a model that the presses change.
struct Window {
    app: AppState,
    rt: Runtime<PiluzViewState>,
}

impl Window {
    fn new() -> Self {
        let mut app = demo_dm_inbox_app_state();
        for acct in &mut app.accounts {
            show_messages(acct);
        }
        let rt = runtime(PiluzViewState::from_app_state(&app));
        Self { app, rt }
    }

    /// Clicks `key` and shows what it queued in the same animated change, as the app's poll does
    /// in the frame of the click. The faults found in the 20 frames after it, which cover the
    /// 0.3 s of a default fade.
    fn click(&mut self, key: &str) -> Vec<String> {
        self.rt.click(key);
        self.faults_after_actions()
    }

    fn key(&mut self, key: rune::Key) -> Vec<String> {
        self.rt.key(rune::KeyEvent::from(key));
        frames(&mut self.rt, 1);
        self.faults_after_actions()
    }

    fn faults_after_actions(&mut self) -> Vec<String> {
        let mut faults = blended(&self.rt);
        for action in crate::intent::test_support::drain_ui_actions(&mut self.rt.state) {
            reduce(&mut self.app, ModelInput::Ui(action));
        }
        for acct in &mut self.app.accounts {
            show_messages(acct);
        }
        let app = self.app.clone();
        self.rt.update(move |s, tx| {
            s.sync_from_app_state(&app);
            tx.animated();
        });
        for _ in 0..20 {
            frames(&mut self.rt, 1);
            faults.extend(blended(&self.rt));
        }
        faults.sort();
        faults.dedup();
        settle(&mut self.rt);
        faults
    }
}

/// Gives the open Conversation or feed of `acct` messages, as the local cache does.
fn show_messages(acct: &mut AccountState) {
    match (&acct.active_view, acct.messages.conversation.clone()) {
        (_, Some(open)) if acct.messages.is_empty() => {
            let views = messages(&open, 301..=330);
            acct.messages.finish_resync(views, true);
        }
        (Some(ActiveView::CombinedFeed | ActiveView::Mentions | ActiveView::Starred), None) => {
            let topic = ConversationKey::channel_topic(ChannelId(3), "welcome");
            acct.set_feed(messages(&topic, 401..=430));
        }
        _ => {}
    }
}

/// Every element that is leaving or part of the way through a fade, and every group the renderer
/// would have to blend. The buttons of a message stay at zero until the pointer is on it.
fn blended(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    let layers = rt
        .instances()
        .iter()
        .filter(|i| i.kind() == Some(Kind::Layer))
        .count();
    rt.elements()
        .into_iter()
        .filter(|e| e.exiting || (e.opacity > 0.0 && e.opacity < 1.0))
        .map(|e| format!("{} {}", if e.exiting { "leaving" } else { "faint" }, e.path))
        .chain((layers > 0).then(|| "a blended group".to_owned()))
        .collect()
}

fn assert_whole(surface: &str, faults: &[String]) {
    assert!(
        faults.is_empty(),
        "{surface}: {} faults, first {:?}",
        faults.len(),
        &faults[..faults.len().min(4)]
    );
}

#[test]
fn navigation_shows_only_the_new_view() {
    let mut w = Window::new();
    for (surface, key, shown) in [
        ("Topic", "channel-3/topic-1", "message-rows"),
        ("Channel", "channel-9/topic-0", "message-rows"),
        ("Combined Feed", "view-feed", "message-rows"),
        ("Mentions", "view-mentions", "message-rows"),
        ("Starred", "view-starred", "message-rows"),
        ("Unread", "view-unread", "unread-0"),
        ("Inbox", "view-inbox", "dm-inbox-empty"),
        ("Direct Message", "dm-inbox-row-0", "dm-thread-header"),
        ("next Direct Message", "dm-inbox-row-1", "dm-thread-header"),
        ("back to a Topic", "channel-3/topic-0", "composer"),
    ] {
        let faults = w.click(key);
        assert_whole(surface, &faults);
        assert!(w.rt.find(shown).is_some(), "{surface}: no {shown}");
    }
}

#[test]
fn an_organization_switch_shows_only_the_new_organization() {
    let mut w = Window::new();
    let other = w.app.accounts[1].id.0.clone();
    assert_whole("open the switcher", &w.click("org-switcher-trigger"));
    assert!(w.rt.find("org-switcher").is_some());
    assert_whole("pick", &w.click(&format!("org-switcher-row-{other}")));
    assert!(w.rt.find("channel-4").is_some(), "the new Organization");
    assert!(w.rt.find("channel-3").is_none(), "the old Organization");
}

#[test]
fn the_message_menu_opens_and_closes_whole() {
    let mut w = Window::new();
    assert_whole("open the message menu", &w.click("message-menu-133"));
    assert!(w.rt.find("message-menu").is_some());
    assert_whole("close the message menu", &w.key(rune::Key::Escape));
    assert!(w.rt.find("message-menu").is_none());
}

#[test]
fn dialogs_and_panels_open_and_close_whole() {
    let mut w = Window::new();
    for (surface, open, shown) in [
        ("Settings", "open-settings", "settings-body"),
        ("Channel browser", "browse-channels", "channel-browser-list"),
        ("Direct Message picker", "new-dm", "dm-picker-start"),
        ("emoji picker", "controls/emoji", "emoji-picker"),
        ("Channel menu", "channel-actions-3", "channel-menu"),
    ] {
        assert_whole(&format!("open {surface}"), &w.click(open));
        assert!(w.rt.find(shown).is_some(), "{surface}: no {shown}");
        assert_whole(&format!("close {surface}"), &w.key(rune::Key::Escape));
        assert!(w.rt.find(shown).is_none(), "{surface}: still open");
    }
    for surface in ["hide the sidebar", "show the sidebar"] {
        assert_whole(surface, &w.click("toggle-sidebar"));
    }
    for surface in ["fold a Channel", "unfold a Channel"] {
        assert_whole(surface, &w.click("channel-3/header/toggle"));
    }
}

const GROUP_SIZE: (u32, u32) = (200, 100);

/// An emoji, so that the image atlas holds something, and a faded group of two boxes with a gap
/// between them.
fn faded_group(_: &(), _: &mut Cx<()>) -> El {
    let grey = Color::srgb(0x80_80_80);
    let bar = |key: &'static str| el().key(key).size(120.0, 10.0).fill(grey);
    row()
        .size(GROUP_SIZE.0 as f32, GROUP_SIZE.1 as f32)
        .fill(Color::BLACK)
        .child(text("🎉🔥🚀").font(TextStyle::new(20.0, 400.0)).w(80.0))
        .child(
            col()
                .key("group")
                .size(120.0, 100.0)
                .opacity(0.5)
                .child(bar("top"))
                .child(el().key("gap").h(80.0))
                .child(bar("bottom")),
        )
}

/// Draws the next frame of [`faded_group`] and returns the first pixel that is wrong in it.
fn fault_in_group(gpu: &Gpu, renderer: &mut Renderer, rt: &mut Runtime<()>) -> Option<String> {
    let (w, h) = GROUP_SIZE;
    let target = Offscreen::new(&gpu.device, w, h);
    rt.frame(1.0 / 60.0);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, rt);
    let rgba = target.read(&gpu.device);
    let pixels = rgba.as_chunks::<4>().0;
    let at = |x: u32, y: u32| pixels[(y * w + x) as usize];
    if !(0..h).any(|y| (0..80).any(|x| at(x, y)[0] > 100)) {
        return Some("no emoji, so the atlas has no pixels".to_owned());
    }
    let near = |px: [u8; 4], want: u8| px[..3].iter().all(|c| c.abs_diff(want) <= 2);
    let gap = (12..88).flat_map(|y| (80..200).map(move |x| ("gap", x, y, 0)));
    let bars = [("bar", 140, 5, 0x40), ("bar", 140, 95, 0x40)];
    gap.chain(bars)
        .find(|&(_, x, y, want)| !near(at(x, y), want))
        .map(|(part, x, y, _)| format!("{part} at {x},{y}: {:?}", at(x, y)))
}

/// The window has no fades of its own, but any opacity, rounded clip or scroll fade added to it
/// later makes such a group.
///
/// Rune draws the first frames with one large shader, and later ones with a small shader for each
/// kind of paint, which a thread builds after the first frame. Both must draw the group. At the
/// pinned commit the large one cannot on WARP, the software adapter of Windows and the only one CI
/// has there, so on WARP only the small ones are checked (Gap 26).
#[test]
fn a_faded_group_draws_its_own_pixels_and_no_emoji() {
    let gpu = match Gpu::try_new(Gpu::instance(), None) {
        Ok(gpu) => gpu,
        Err(error) => {
            eprintln!("skipped, no GPU adapter: {error}");
            return;
        }
    };
    let info = gpu.device.adapter_info();
    let adapter = format!("{} ({:?})", info.name, info.backend);
    if info.backend == rune::gpu::Backend::Noop {
        eprintln!("skipped, noop GPU adapter: {adapter}");
        return;
    }
    let size = (GROUP_SIZE.0 as f32, GROUP_SIZE.1 as f32);
    let mut rt = Runtime::new((), faded_group, size, Env::new(true, 1.0));
    let mut renderer = Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);

    let large = fault_in_group(&gpu, &mut renderer, &mut rt);
    eprintln!("large shader on {adapter}: {large:?}");
    if !rune::gpu::present_policy::is_dx12_warp(&info) {
        assert_eq!(large, None, "large shader on {adapter}");
    }

    // The second frame starts the thread.
    fault_in_group(&gpu, &mut renderer, &mut rt);
    renderer.wait_pinned();
    let small = fault_in_group(&gpu, &mut renderer, &mut rt);
    eprintln!("small shaders on {adapter}: {small:?}");
    assert_eq!(small, None, "small shaders on {adapter}");
}
