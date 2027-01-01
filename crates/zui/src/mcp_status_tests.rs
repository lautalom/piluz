//! Tests for the MCP status bar indicator, hover/focus expansion, click setup panel,
//! copyable commands, keyboard operation, and WCAG 2.2 AA audits across all three variants.

use rune::{Key, KeyEvent, Mods, Runtime};

use crate::PiluzViewState;
use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    NARROW, SHORT, TILED, assert_audit_clean, element, press, settle, show, sized,
};
use crate::mcp_status::{
    HOVER_CARD, McpBarVariant, McpClientStatus, McpSetupClient, PANEL, TRIGGER, shell_arg_for,
};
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

#[test]
fn hover_card_caps_rows_and_fits_inside_window_with_many_clients() {
    let mut v = PiluzViewState::demo_mcp_scene(McpBarVariant::PillPopover, true, true, false);
    v.shared.mcp_clients = (0..20)
        .map(|i| McpClientStatus {
            session_id: format!("s-{i}"),
            name: Some(format!("Agent {i}")),
            version: Some("1.0.0".to_owned()),
            protocol_version: Some("2025-11-25".to_owned()),
            connected_at_unix_ms: 1_700_000_000_000 + i,
            last_tool: Some("find_conversations".to_owned()),
        })
        .collect();
    let rt = sized(v, SHORT);
    let card = element(&rt, HOVER_CARD);
    assert!(
        card.rect[1] >= 0.0 && card.rect[1] + card.rect[3] <= SHORT.1,
        "hover card spilled outside window: {:?} in {:?}",
        card.rect,
        SHORT
    );
    assert!(shown(&rt, "more"), "expected +15 overflow indicator");
    assert!(!shown(&rt, "agent-5"), "hover should cap at 5 rows");
}

#[test]
fn hover_strips_leading_v_from_version() {
    let mut v = PiluzViewState::demo_mcp_scene(McpBarVariant::PillPopover, true, true, false);
    v.shared.mcp_clients[0].version = Some("v2.1.4".to_owned());
    let rt = runtime(v);
    let has_vv = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.as_deref().or(e.label.as_deref()))
        .any(|txt| txt.contains("vv"));
    assert!(!has_vv, "version badge doubled the leading v");
    assert!(
        rt.elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .any(|txt| txt.contains("v2.1.4"))
    );
}

#[test]
fn shell_arg_quotes_special_characters_for_unix_and_windows() {
    assert_eq!(shell_arg_for("/opt/piluz/piluz", false), "/opt/piluz/piluz");
    assert_eq!(
        shell_arg_for("/tmp/my app/piluz", false),
        "'/tmp/my app/piluz'"
    );
    assert_eq!(
        shell_arg_for("/tmp/a'b/piluz", false),
        "'/tmp/a'\\''b/piluz'"
    );
    assert_eq!(shell_arg_for("/tmp/a[1]/piluz", false), "'/tmp/a[1]/piluz'");
    assert_eq!(
        shell_arg_for("/tmp/{a,b}/piluz", false),
        "'/tmp/{a,b}/piluz'"
    );
    assert_eq!(
        shell_arg_for("/tmp/$HOME/piluz", false),
        "'/tmp/$HOME/piluz'"
    );

    // Windows: Claude Code uses PowerShell single-quoting (`'` doubled); Other uses double
    // quotes so cmd.exe and MCP stdio configs parse the command without PowerShell syntax.
    assert_eq!(
        shell_arg_for(r"C:\Users\alice\piluz.exe", true),
        r"'C:\Users\alice\piluz.exe'"
    );
    assert_eq!(
        shell_arg_for(r"C:\a'b\$env:X\piluz.exe", true),
        r"'C:\a''b\$env:X\piluz.exe'"
    );
    assert_eq!(
        McpSetupClient::ClaudeCode.snippet_for(r"C:\Users\alice\piluz.exe", true),
        r"claude mcp add --scope user piluz -- 'C:\Users\alice\piluz.exe' --mcp"
    );
    assert_eq!(
        McpSetupClient::Other.snippet_for(r"C:\Users\alice\piluz.exe", true),
        r#""C:\Users\alice\piluz.exe" --mcp"#
    );

    let tricky = "/tmp/my's [1]{a,b}$HOME/piluz";
    let expected_quoted = "'/tmp/my'\\''s [1]{a,b}$HOME/piluz'";
    assert_eq!(
        McpSetupClient::ClaudeCode.snippet_for(tricky, false),
        format!("claude mcp add --scope user piluz -- {expected_quoted} --mcp")
    );
    assert_eq!(
        McpSetupClient::Other.snippet_for(tricky, false),
        format!("{expected_quoted} --mcp")
    );
}

#[test]
fn readme_snippets_match_ui_snippets() -> Result<(), Box<dyn std::error::Error>> {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"))?;
    let mac_bin = "/Applications/Piluz.app/Contents/MacOS/piluz";
    for client in [
        McpSetupClient::ClaudeCode,
        McpSetupClient::Codex,
        McpSetupClient::OpenCode,
        McpSetupClient::Antigravity,
    ] {
        let snippet = client.snippet(mac_bin);
        assert!(
            readme.contains(&snippet),
            "README.md does not contain UI snippet for {client:?}:\n{snippet}"
        );
    }
    Ok(())
}
