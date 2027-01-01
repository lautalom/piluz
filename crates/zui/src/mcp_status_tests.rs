//! Tests for the MCP status bar indicator, hover/focus expansion, click setup panel,
//! copyable commands, keyboard operation, and WCAG 2.2 AA audits across all three variants.

use rune::{Key, KeyEvent, Mods, Runtime};

use crate::PiluzViewState;
use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    NARROW, SHORT, TILED, assert_audit_clean, element, press, settle, show, sized,
};
use crate::mcp_status::{HOVER_CARD, McpBarVariant, McpSetupClient, PANEL, TRIGGER};
use crate::tests::{frames, runtime};

type Window = Runtime<PiluzViewState>;

const ALL_VARIANTS: [McpBarVariant; 3] = [
    McpBarVariant::PillPopover,
    McpBarVariant::InlineBarModal,
    McpBarVariant::StripDrawer,
];

fn shown(rt: &Window, suffix: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

fn chord_m(rt: &mut Window) {
    rt.key(KeyEvent {
        key: Key::Command('m'),
        mods: Mods {
            ctrl: true,
            shift: true,
            ..Mods::default()
        },
    });
    frames(rt, 3);
}

#[test]
fn all_variants_show_quiet_and_connected_states_and_pass_audit() {
    for variant in ALL_VARIANTS {
        for connected in [false, true] {
            for size in [TILED, SHORT, NARROW] {
                let v = PiluzViewState::demo_mcp_scene(variant, connected, false, false);
                let rt = sized(v, size);
                assert!(
                    shown(&rt, TRIGGER),
                    "{variant:?} connected={connected} {size:?}"
                );
                assert!(
                    !shown(&rt, HOVER_CARD),
                    "{variant:?} hover should start closed"
                );
                assert!(!shown(&rt, PANEL), "{variant:?} panel should start closed");
                if connected {
                    let label = element(&rt, TRIGGER).label.unwrap_or_default();
                    assert!(
                        label.contains("Claude Code") && label.contains("Codex"),
                        "{variant:?}: {label}"
                    );
                }
                assert_audit_clean(&rt, &format!("{variant:?} connected={connected} {size:?}"));
            }
        }
    }
}

#[test]
fn pointer_hover_expands_details_and_leaving_closes_it() {
    for variant in ALL_VARIANTS {
        let v = PiluzViewState::demo_mcp_scene(variant, true, false, false);
        let mut rt = runtime(v);
        let rect = element(&rt, TRIGGER).rect;
        rt.pointer_move(rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        settle(&mut rt);
        assert!(
            rt.state.mcp_hover_open,
            "{variant:?} should expand on hover"
        );
        assert!(shown(&rt, HOVER_CARD), "{variant:?} missing hover card");
        assert_audit_clean(&rt, &format!("{variant:?} hover"));

        rt.pointer_move(10.0, 10.0);
        settle(&mut rt);
        assert!(
            !rt.state.mcp_hover_open,
            "{variant:?} should collapse on leave"
        );
        assert!(!shown(&rt, HOVER_CARD), "{variant:?} hover card lingered");
    }
}

#[test]
fn keyboard_focus_and_chord_reach_hover_details_and_setup_panel() {
    for variant in ALL_VARIANTS {
        let mut v = PiluzViewState::demo_mcp_scene(variant, true, false, false);
        v.shared.mcp_binary_path = "/opt/piluz/bin/piluz".to_owned();
        let mut rt = runtime(v);

        // Shift+Tab from window start wraps to the bottom status bar indicator, showing details.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        settle(&mut rt);
        let focused = rt
            .elements()
            .into_iter()
            .find(|e| e.focused && !e.exiting)
            .map(|e| e.path)
            .unwrap_or_default();
        assert!(focused.ends_with(TRIGGER), "{variant:?}: {focused}");
        assert!(
            rt.state.mcp_hover_open && shown(&rt, HOVER_CARD),
            "{variant:?}: keyboard focus must reveal hover details"
        );

        // Escape dismisses the keyboard hover preview cleanly.
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(!rt.state.mcp_hover_open, "{variant:?}");

        // Enter on the focused trigger opens the setup panel.
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(
            rt.state.is_mcp_panel_open() && shown(&rt, PANEL),
            "{variant:?}"
        );
        assert_audit_clean(&rt, &format!("{variant:?} panel"));

        // Escape closes the panel and returns focus to the trigger.
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(!rt.state.is_mcp_panel_open(), "{variant:?}");
        let focused = rt
            .elements()
            .into_iter()
            .find(|e| e.focused && !e.exiting)
            .map(|e| e.path)
            .unwrap_or_default();
        assert!(focused.ends_with(TRIGGER), "{variant:?}: {focused}");

        // Cmd/Ctrl+Shift+M toggles the panel from anywhere.
        chord_m(&mut rt);
        assert!(rt.state.is_mcp_panel_open(), "{variant:?}");
        chord_m(&mut rt);
        assert!(!rt.state.is_mcp_panel_open(), "{variant:?}");
    }
}

#[test]
fn clicking_opens_setup_with_copyable_commands_using_real_binary_path() {
    let custom_bin = "/home/alice/my apps/piluz";
    for variant in ALL_VARIANTS {
        let mut v = PiluzViewState::demo_mcp_scene(variant, false, false, false);
        v.shared.mcp_binary_path = custom_bin.to_owned();
        let mut rt = runtime(v);
        let board = rune::clipboard::memory();
        rt.use_clipboard(&board);

        rt.click(TRIGGER);
        settle(&mut rt);
        assert!(rt.state.is_mcp_panel_open(), "{variant:?}");
        assert!(shown(&rt, "empty-agents"), "{variant:?}");
        assert!(shown(&rt, "troubleshooting"), "{variant:?}");
        assert_audit_clean(&rt, &format!("{variant:?} empty panel"));

        // Copy the binary path.
        rt.click("mcp-copy-binary");
        settle(&mut rt);
        assert_eq!(
            board.text().map(|t| t.to_string()).as_deref(),
            Some(custom_bin)
        );

        // Copy each README client's setup command/snippet.
        for client in McpSetupClient::ALL {
            if variant == McpBarVariant::StripDrawer {
                let key = client.copy_key();
                rt.update(move |_, tx| tx.scroll_into_view_in("body", key));
                settle(&mut rt);
            } else {
                rt.click(client.key());
                settle(&mut rt);
            }
            rt.click(client.copy_key());
            settle(&mut rt);
            let copied = board.text().map(|t| t.to_string()).unwrap_or_default();
            assert!(
                copied.contains(custom_bin),
                "{variant:?} {client:?}: {copied}"
            );
            assert!(copied.contains("--mcp"), "{variant:?} {client:?}: {copied}");
        }
    }
}

#[test]
fn all_variants_and_panels_pass_audit_in_every_translated_locale() {
    let mut rt = sized(
        PiluzViewState::demo_mcp_scene(McpBarVariant::PillPopover, true, false, false),
        SHORT,
    );
    for locale in translated_and_english_locales() {
        for variant in ALL_VARIANTS {
            for (hover, click) in [(false, false), (true, false), (false, true)] {
                let mut v = PiluzViewState::demo_mcp_scene(variant, true, hover, click);
                v.set_locale(locale);
                show(&mut rt, v);
                assert_audit_clean(&rt, &format!("{locale} {variant:?} h={hover} c={click}"));
            }
        }
    }
}
