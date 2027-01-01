//! Bottom status bar MCP indicator, hover/focus detail expansion, and click setup panel.
//!
//! Three visual variants share the same presence model (`SharedWindowState::mcp_clients`) and
//! setup data (`SharedWindowState::mcp_binary_path`):
//! - [`McpBarVariant::PillPopover`] (default): compact pill in the status bar with an anchored
//!   hover detail card and an anchored tabbed setup popover.
//! - [`McpBarVariant::InlineBarModal`]: inline agent chips in the status bar that expand the bar
//!   itself in place on hover/focus, and open a centered modal dialog on click.
//! - [`McpBarVariant::StripDrawer`]: compact activity strip with a tabular hover card and a
//!   bottom-anchored drawer showing all clients side-by-side.

use rune::{Align, Color, El, Key, KeyEvent, ScrollSpec, Side, Tx, col, el, icon, row, text};

use crate::composer::{action_button, small_button};
use crate::dm_inbox::format_compact_time;
use crate::i18n::{Tr, t};
use crate::icons::{CHECK, COPY};
use crate::overlay::ActiveOverlay;
use crate::shortcuts::{handle_global_chord, has_command_mods, modifier_name};
use crate::state::{HasViewState, PiluzViewState};
#[cfg(any(debug_assertions, test, feature = "scenes"))]
use crate::theme::BODY;
use crate::theme::{BODY_STRONG, HEADING, MONO_SMALL, Palette, SECTION, SMALL};
use crate::view::{current_unix_secs, dialog_header, format_message_time, name_for};
#[cfg(any(debug_assertions, test, feature = "scenes"))]
use crate::view::{modal_backdrop, modal_card};

/// Element key of the bottom-bar trigger button.
pub(crate) const TRIGGER: &str = "mcp-indicator";
/// Element key of the hover/focus detail card.
pub(crate) const HOVER_CARD: &str = "mcp-hover-card";
/// Element key of the open click setup view.
pub(crate) const PANEL: &str = "mcp-panel";
const CLOSE_BUTTON: &str = "mcp-close";
const MAX_HOVER_AGENTS: usize = 5;

/// One connected `piluz --mcp` session projected for `zui`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpClientStatus {
    pub session_id: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub protocol_version: Option<String>,
    pub connected_at_unix_ms: i64,
    pub last_tool: Option<String>,
}

impl McpClientStatus {
    pub(crate) fn display_name(&self, tr: Tr) -> String {
        self.name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| t!(tr, "mcp.unnamed_client").to_owned())
    }
}

/// Visual layout variant for the MCP status indicator, hover expansion, and click view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpBarVariant {
    #[default]
    PillPopover,
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    InlineBarModal,
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    StripDrawer,
}

#[cfg(any(debug_assertions, test, feature = "scenes"))]
fn active_variant(v: &PiluzViewState) -> McpBarVariant {
    v.shared.mcp_variant
}

#[cfg(not(any(debug_assertions, test, feature = "scenes")))]
fn active_variant(_v: &PiluzViewState) -> McpBarVariant {
    McpBarVariant::PillPopover
}

/// AI clients documented in `README.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpSetupClient {
    #[default]
    ClaudeCode,
    Codex,
    OpenCode,
    Antigravity,
    Other,
}

impl McpSetupClient {
    pub const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::OpenCode,
        Self::Antigravity,
        Self::Other,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::ClaudeCode => "mcp-client-claude",
            Self::Codex => "mcp-client-codex",
            Self::OpenCode => "mcp-client-opencode",
            Self::Antigravity => "mcp-client-antigravity",
            Self::Other => "mcp-client-other",
        }
    }

    pub(crate) fn copy_key(self) -> &'static str {
        match self {
            Self::ClaudeCode => "mcp-copy-claude",
            Self::Codex => "mcp-copy-codex",
            Self::OpenCode => "mcp-copy-opencode",
            Self::Antigravity => "mcp-copy-antigravity",
            Self::Other => "mcp-copy-other",
        }
    }

    pub(crate) fn name(self, tr: Tr) -> &'static str {
        match self {
            Self::ClaudeCode => t!(tr, "mcp.client_claude"),
            Self::Codex => t!(tr, "mcp.client_codex"),
            Self::OpenCode => t!(tr, "mcp.client_opencode"),
            Self::Antigravity => t!(tr, "mcp.client_antigravity"),
            Self::Other => t!(tr, "mcp.client_other"),
        }
    }

    pub(crate) fn hint(self, tr: Tr) -> &'static str {
        match self {
            Self::ClaudeCode => {
                if cfg!(target_os = "windows") {
                    t!(tr, "mcp.hint_claude_windows")
                } else {
                    t!(tr, "mcp.hint_claude")
                }
            }
            Self::Codex => t!(tr, "mcp.hint_codex"),
            Self::OpenCode => t!(tr, "mcp.hint_opencode"),
            Self::Antigravity => t!(tr, "mcp.hint_antigravity"),
            Self::Other => t!(tr, "mcp.hint_other"),
        }
    }

    /// Copyable command or configuration snippet using the running binary's path.
    pub fn snippet(self, binary_path: &str) -> String {
        self.snippet_for(binary_path, cfg!(target_os = "windows"))
    }

    pub(crate) fn snippet_for(self, binary_path: &str, windows: bool) -> String {
        let bin = if binary_path.trim().is_empty() {
            "piluz"
        } else {
            binary_path.trim()
        };
        let json_bin = serde_json_string(bin);
        match self {
            Self::ClaudeCode => {
                format!(
                    "claude mcp add --scope user piluz -- {} --mcp",
                    shell_arg_for(bin, windows)
                )
            }
            Self::Codex => {
                format!("[mcp_servers.piluz]\ncommand = {json_bin}\nargs = [\"--mcp\"]")
            }
            Self::OpenCode => format!(
                "{{\n  \"mcp\": {{\n    \"servers\": {{\n      \"piluz\": {{\n        \"type\": \"local\",\n        \"command\": [{json_bin}, \"--mcp\"]\n      }}\n    }}\n  }},\n  \"permissions\": [\n    {{ \"action\": \"piluz_send_message\", \"resource\": \"*\", \"effect\": \"ask\" }}\n  ]\n}}"
            ),
            Self::Antigravity => format!(
                "{{\n  \"mcpServers\": {{\n    \"piluz\": {{\n      \"command\": {json_bin},\n      \"args\": [\"--mcp\"]\n    }}\n  }}\n}}"
            ),
            Self::Other => {
                let arg = if windows {
                    windows_double_quote_arg(bin)
                } else {
                    shell_arg_for(bin, false)
                };
                format!("{arg} --mcp")
            }
        }
    }
}

/// Which snippet was last copied inside the MCP setup panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpCopyTarget {
    BinaryPath,
    Client(McpSetupClient),
}

/// State of the open MCP panel overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPanelState {
    pub client: McpSetupClient,
    pub copied: Option<McpCopyTarget>,
}

pub(crate) fn default_mcp_binary_path() -> String {
    if cfg!(target_os = "macos") {
        "/Applications/Piluz.app/Contents/MacOS/piluz".to_owned()
    } else if cfg!(target_os = "windows") {
        "piluz.exe".to_owned()
    } else {
        "piluz".to_owned()
    }
}

fn is_safe_unquoted_arg(raw: &str) -> bool {
    !raw.is_empty()
        && raw.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@' | ',' | '=')
        })
}

fn windows_double_quote_arg(raw: &str) -> String {
    if is_safe_unquoted_arg(raw) {
        raw.to_owned()
    } else {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
}

pub(crate) fn shell_arg_for(raw: &str, windows: bool) -> String {
    if is_safe_unquoted_arg(raw) {
        return raw.to_owned();
    }
    if windows {
        // PowerShell single-quoted literals preserve `$`, backticks, and wildcards verbatim.
        format!("'{}'", raw.replace('\'', "''"))
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

fn serde_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn is_mcp_chord(ev: &KeyEvent) -> bool {
    ev.is_command('m') && ev.mods.shift && !ev.mods.alt
}

pub(crate) fn mcp_chord(tr: Tr) -> String {
    t!(
        tr,
        "key.mcp",
        modifier = modifier_name(tr, cfg!(target_os = "macos"))
    )
}

pub(crate) fn toggle_mcp_panel(v: &mut PiluzViewState, tx: &mut Tx, ring: bool) {
    if v.is_mcp_panel_open() {
        close_panel(v, tx);
    } else {
        v.mcp_hover_open = false;
        v.open_overlay(ActiveOverlay::McpPanel(McpPanelState::default()));
        tx.focus_when_shown(CLOSE_BUTTON, ring);
    }
}

fn close_panel(v: &mut PiluzViewState, tx: &mut Tx) {
    if v.is_mcp_panel_open() {
        v.close_overlay();
    }
    tx.return_focus(TRIGGER, tx.focus_visible());
}

fn indicator_label(v: &PiluzViewState, tr: Tr) -> String {
    let clients = &v.shared.mcp_clients;
    if clients.is_empty() {
        t!(tr, "mcp.idle_label").to_owned()
    } else {
        let names: Vec<String> = clients.iter().map(|c| c.display_name(tr)).collect();
        t!(tr, "mcp.connected_label", names = names.join(", "))
    }
}

fn connected_since_text(v: &PiluzViewState, tr: Tr, connected_at_unix_ms: i64) -> String {
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let secs = connected_at_unix_ms / 1000;
    let rel = format_compact_time(tr, secs, now_secs, v.timestamp_tz);
    let clock = format_message_time(tr, secs, now_secs, v.timestamp_tz);
    if rel == t!(tr, "time.now") || rel == clock {
        t!(tr, "mcp.connected_since", time = clock)
    } else {
        t!(tr, "mcp.connected_since", time = format!("{clock} ({rel})"))
    }
}

fn last_tool_text(tr: Tr, client: &McpClientStatus) -> String {
    match client.last_tool.as_deref() {
        Some(tool) => t!(tr, "mcp.last_tool", tool = tool),
        None => t!(tr, "mcp.no_tool_yet").to_owned(),
    }
}

fn compact_names_summary(tr: Tr, clients: &[McpClientStatus]) -> String {
    match clients {
        [] => String::new(),
        [only] => only.display_name(tr),
        [first, second] => format!("{}, {}", first.display_name(tr), second.display_name(tr)),
        [first, rest @ ..] => {
            let more = t!(tr, "mcp.more", count = rest.len());
            format!("{} {more}", first.display_name(tr))
        }
    }
}

fn status_dot(key: &'static str, color: Color) -> El {
    el().key(key)
        .size(7.0, 7.0)
        .shrink_by(0.0)
        .radius(3.5)
        .fill(color)
        .a11y_hidden()
}

/// Bottom status bar indicator for the active [`McpBarVariant`].
pub(crate) fn mcp_indicator<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let clients = &v.shared.mcp_clients;
    let connected = !clients.is_empty();
    let open = v.is_mcp_panel_open();
    let dot_color = if connected { p.online } else { p.text_faint };
    let help = format!("{} ({})", t!(tr, "mcp.panel_title"), mcp_chord(tr));
    let label = indicator_label(v, tr);

    let trigger_base = |body: El| {
        body.key(TRIGGER)
            .role("button")
            .label(label)
            .help(help)
            .expanded(open)
            .focus_ring(2.0, -1.0, p.accent)
            .on_hover_change(|s: &mut S, inside, tx| {
                let v = s.view_state_mut();
                if v.is_mcp_panel_open() {
                    v.mcp_hover_open = false;
                } else {
                    v.mcp_hover_open = inside || (tx.focus_within(TRIGGER) && tx.focus_visible());
                }
            })
            .on_focus_within_change(|s: &mut S, focused, tx| {
                let v = s.view_state_mut();
                if v.is_mcp_panel_open() {
                    v.mcp_hover_open = false;
                } else {
                    v.mcp_hover_open = (focused && tx.focus_visible()) || tx.is_hovered(TRIGGER);
                }
            })
            .on_press(|s: &mut S, tx: &mut Tx| {
                let ring = tx.focus_visible();
                toggle_mcp_panel(s.view_state_mut(), tx, ring);
            })
    };

    match active_variant(v) {
        McpBarVariant::PillPopover => {
            let summary = compact_names_summary(tr, clients);
            let pill = row()
                .h(24.0)
                .min_w(24.0)
                .px(8.0)
                .gap(6.0)
                .radius(12.0)
                .center_y()
                .max_w(260.0)
                .fill(if open || connected {
                    p.raised
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if connected {
                        p.hairline
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover(p.raised)
                .child(status_dot("dot", dot_color))
                .child(
                    text(t!(tr, "mcp.label"))
                        .key("prefix")
                        .font(SMALL)
                        .color(if connected {
                            p.text_muted
                        } else {
                            p.text_faint
                        })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .children((!summary.is_empty()).then(|| {
                    text(summary)
                        .key("names")
                        .font(SMALL)
                        .color(p.text)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden()
                }));
            trigger_base(pill)
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::InlineBarModal => {
            let chips = clients.iter().take(3).enumerate().map(|(i, client)| {
                row()
                    .key(format!("chip-{i}"))
                    .h(20.0)
                    .px(6.0)
                    .gap(5.0)
                    .radius(4.0)
                    .center_y()
                    .fill(p.raised)
                    .border(1.0, p.hairline)
                    .a11y_hidden()
                    .child(status_dot("dot", p.online))
                    .child(
                        text(client.display_name(tr))
                            .key("name")
                            .font(SMALL)
                            .color(p.text)
                            .a11y_hidden(),
                    )
            });
            let extra = (clients.len() > 3).then(|| {
                text(t!(tr, "mcp.more", count = clients.len() - 3))
                    .key("extra")
                    .font(SMALL)
                    .color(p.text_muted)
                    .a11y_hidden()
            });
            let summary_row = row()
                .key("summary")
                .min_h(24.0)
                .min_w(24.0)
                .px(6.0)
                .gap(6.0)
                .radius(6.0)
                .center_y()
                .hover(p.raised)
                .child(status_dot("dot", dot_color))
                .child(
                    text(t!(tr, "mcp.label"))
                        .key("prefix")
                        .font(SMALL)
                        .color(p.text_muted)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .children(chips)
                .children(extra);
            let inline_details =
                (v.mcp_hover_open && !open).then(|| inline_hover_details(p, v, tr));
            let container = col()
                .gap(4.0)
                .shrink()
                .min_w(0.0)
                .child(summary_row)
                .children(inline_details);
            trigger_base(container)
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::StripDrawer => {
            let latest_tool = clients.iter().rev().find_map(|c| c.last_tool.as_deref());
            let summary = compact_names_summary(tr, clients);
            let strip = row()
                .h(24.0)
                .min_w(24.0)
                .px(7.0)
                .gap(6.0)
                .radius(4.0)
                .center_y()
                .max_w(340.0)
                .fill(if open { p.raised } else { Color::TRANSPARENT })
                .hover(p.raised)
                .child(status_dot("dot", dot_color))
                .child(
                    text(t!(tr, "mcp.label"))
                        .key("prefix")
                        .font(MONO_SMALL)
                        .color(if connected { p.text } else { p.text_faint })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .children(connected.then(|| {
                    text(format!("{}", clients.len()))
                        .key("count")
                        .font(MONO_SMALL)
                        .color(p.online)
                        .shrink_by(0.0)
                        .a11y_hidden()
                }))
                .children((!summary.is_empty()).then(|| {
                    text(summary)
                        .key("names")
                        .font(SMALL)
                        .color(p.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden()
                }))
                .children(latest_tool.map(|tool| {
                    el().key("tool-badge")
                        .px(5.0)
                        .py(1.0)
                        .radius(3.0)
                        .fill(p.code_bg)
                        .a11y_hidden()
                        .child(
                            text(tool.to_owned())
                                .key("tool")
                                .font(MONO_SMALL)
                                .color(p.text_muted)
                                .a11y_hidden(),
                        )
                }));
            trigger_base(strip)
        }
    }
}

#[cfg(any(debug_assertions, test, feature = "scenes"))]
fn inline_hover_details(p: &Palette, v: &PiluzViewState, tr: Tr) -> El {
    let clients = &v.shared.mcp_clients;
    let body = col()
        .key(HOVER_CARD)
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(3.0)
        .radius(6.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
        .a11y_hidden();
    if clients.is_empty() {
        return body.child(
            text(format!(
                "{} — {}",
                t!(tr, "mcp.no_agents"),
                t!(tr, "mcp.no_agents_hint")
            ))
            .key("empty")
            .font(SMALL)
            .color(p.text_muted)
            .a11y_hidden(),
        );
    }
    let extra = clients.len().saturating_sub(MAX_HOVER_AGENTS);
    body.children(
        clients
            .iter()
            .take(MAX_HOVER_AGENTS)
            .enumerate()
            .map(|(i, c)| {
                let ver = c
                    .version
                    .as_deref()
                    .map(|ver| format!(" {}", format_version(tr, ver)))
                    .unwrap_or_default();
                let line = format!(
                    "{}{} | {} | {}",
                    c.display_name(tr),
                    ver,
                    connected_since_text(v, tr, c.connected_at_unix_ms),
                    last_tool_text(tr, c)
                );
                text(line)
                    .key(format!("agent-{i}"))
                    .font(SMALL)
                    .color(p.text_muted)
                    .truncate()
                    .a11y_hidden()
            }),
    )
    .children((extra > 0).then(|| {
        text(t!(tr, "mcp.more", count = extra))
            .key("more")
            .font(SMALL)
            .color(p.text_faint)
            .a11y_hidden()
    }))
}

/// Floating hover/focus-visible detail card for Variants 1 and 3.
pub(crate) fn mcp_hover_overlay(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !v.mcp_hover_open || v.is_mcp_panel_open() || !v.status.has_accounts || v.login.open {
        return None;
    }
    let variant = active_variant(v);
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    if variant == McpBarVariant::InlineBarModal {
        return None;
    }
    let tr = v.tr();
    let clients = &v.shared.mcp_clients;
    match variant {
        McpBarVariant::PillPopover => {
            let card = col()
                .key(HOVER_CARD)
                .role("tooltip")
                .w(330.0)
                .max_w_frac(0.92)
                .padding(10.0)
                .gap(8.0)
                .radius(8.0)
                .fill(p.sidebar)
                .border(1.0, p.hairline)
                .shadow(4.0, 14.0, p.backdrop)
                .anchored_fit(TRIGGER, Side::Top, Align::Start, 6.0);
            if clients.is_empty() {
                Some(
                    card.child(
                        text(t!(tr, "mcp.no_agents"))
                            .key("empty-title")
                            .font(BODY_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(t!(tr, "mcp.no_agents_hint"))
                            .key("empty-hint")
                            .font(SMALL)
                            .color(p.text_muted)
                            .wrap(),
                    ),
                )
            } else {
                let extra = clients.len().saturating_sub(MAX_HOVER_AGENTS);
                Some(
                    card.child(
                        text(t!(tr, "mcp.connected_title"))
                            .key("title")
                            .font(SECTION)
                            .color(p.text_faint),
                    )
                    .children(
                        clients
                            .iter()
                            .take(MAX_HOVER_AGENTS)
                            .enumerate()
                            .map(|(i, c)| hover_agent_row(p, v, tr, i, c)),
                    )
                    .children((extra > 0).then(|| {
                        text(t!(tr, "mcp.more", count = extra))
                            .key("more")
                            .font(SMALL)
                            .color(p.text_muted)
                    }))
                    .child(
                        text(t!(tr, "mcp.no_agents_hint"))
                            .key("click-hint")
                            .font(SMALL)
                            .color(p.text_faint)
                            .wrap(),
                    ),
                )
            }
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::StripDrawer => {
            let card = col()
                .key(HOVER_CARD)
                .role("tooltip")
                .w(450.0)
                .max_w_frac(0.95)
                .padding(10.0)
                .gap(6.0)
                .radius(6.0)
                .fill(p.sidebar)
                .border(1.0, p.hairline)
                .shadow(4.0, 14.0, p.backdrop)
                .anchored_fit(TRIGGER, Side::Top, Align::Start, 6.0);
            if clients.is_empty() {
                return Some(
                    card.child(
                        text(t!(tr, "mcp.no_agents"))
                            .key("empty-title")
                            .font(BODY_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(t!(tr, "mcp.no_agents_hint"))
                            .key("empty-hint")
                            .font(SMALL)
                            .color(p.text_muted)
                            .wrap(),
                    ),
                );
            }
            let header = row()
                .key("table-header")
                .w_full()
                .gap(8.0)
                .pb(4.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
                .child(col_cell(t!(tr, "mcp.col_agent"), 115.0, true, p))
                .child(col_cell(t!(tr, "mcp.col_version"), 60.0, true, p))
                .child(col_cell(t!(tr, "mcp.col_since"), 82.0, true, p))
                .child(col_cell(t!(tr, "mcp.col_tool"), 145.0, true, p));
            let extra = clients.len().saturating_sub(MAX_HOVER_AGENTS);
            let rows = clients
                .iter()
                .take(MAX_HOVER_AGENTS)
                .enumerate()
                .map(|(i, c)| {
                    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
                    let since = format_message_time(
                        tr,
                        c.connected_at_unix_ms / 1000,
                        now_secs,
                        v.timestamp_tz,
                    );
                    let version = c
                        .version
                        .as_deref()
                        .map(|ver| format_version(tr, ver))
                        .unwrap_or_else(|| "—".to_owned());
                    let tool = c.last_tool.as_deref().unwrap_or("—").to_owned();
                    row()
                        .key(format!("row-{i}"))
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(col_cell(&c.display_name(tr), 115.0, false, p))
                        .child(col_cell(&version, 60.0, false, p))
                        .child(col_cell(&since, 82.0, false, p))
                        .child(col_cell(&tool, 145.0, false, p))
                });
            Some(
                card.child(header)
                    .children(rows)
                    .children((extra > 0).then(|| {
                        text(t!(tr, "mcp.more", count = extra))
                            .key("more")
                            .font(SMALL)
                            .color(p.text_muted)
                    })),
            )
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::InlineBarModal => None,
    }
}

#[cfg(any(debug_assertions, test, feature = "scenes"))]
fn col_cell(value: &str, width: f32, header: bool, p: &Palette) -> El {
    text(value.to_owned())
        .font(if header { SECTION } else { MONO_SMALL })
        .color(if header { p.text_faint } else { p.text })
        .w(width)
        .truncate()
}

fn format_version(tr: Tr, raw: &str) -> String {
    let stripped = raw.trim_start_matches(['v', 'V']);
    let clean = if stripped.is_empty() { raw } else { stripped };
    t!(tr, "mcp.version", version = clean)
}

fn hover_agent_row(
    p: &Palette,
    v: &PiluzViewState,
    tr: Tr,
    index: usize,
    client: &McpClientStatus,
) -> El {
    let ver = client.version.as_deref().map(|ver| format_version(tr, ver));
    let meta = format!(
        "{}, {}",
        connected_since_text(v, tr, client.connected_at_unix_ms),
        last_tool_text(tr, client)
    );
    col()
        .key(format!("agent-{index}"))
        .w_full()
        .gap(2.0)
        .padding(6.0)
        .radius(6.0)
        .fill(p.raised)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(status_dot("dot", p.online))
                .child(
                    text(client.display_name(tr))
                        .key("name")
                        .font(BODY_STRONG)
                        .color(p.text)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .children(ver.map(|ver| {
                    text(ver)
                        .key("version")
                        .font(MONO_SMALL)
                        .color(p.text_muted)
                        .shrink_by(0.0)
                })),
        )
        .child(
            text(meta)
                .key("meta")
                .font(SMALL)
                .color(p.text_muted)
                .wrap(),
        )
}

fn mcp_panel_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if is_mcp_chord(ev) || ev.key == Key::Escape {
        close_panel(v, tx);
        return true;
    }
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    let delta = match &ev.key {
        Key::Left | Key::Up if !has_command_mods(ev) => Some(-1isize),
        Key::Right | Key::Down if !has_command_mods(ev) => Some(1isize),
        _ => None,
    };
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    let tabs_navigable = active_variant(v) != McpBarVariant::StripDrawer;
    #[cfg(not(any(debug_assertions, test, feature = "scenes")))]
    let tabs_navigable = true;
    if let Some(delta) = delta
        && let Some(ActiveOverlay::McpPanel(panel)) = &mut v.overlay
        && tabs_navigable
        && tx.focus_within("mcp-client-tabs")
    {
        let all = McpSetupClient::ALL;
        let idx = all.iter().position(|c| *c == panel.client).unwrap_or(0);
        let next = (idx as isize + delta).rem_euclid(all.len() as isize) as usize;
        panel.client = all[next];
        tx.focus_when_shown(all[next].key(), tx.focus_visible());
        return true;
    }
    false
}

/// Click-activated MCP connected agents + setup view for the active [`McpBarVariant`].
pub(crate) fn mcp_panel<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let panel = v.mcp_panel()?;
    let tr = v.tr();
    let close = |s: &mut S, tx: &mut Tx| close_panel(s.view_state_mut(), tx);
    let close_btn =
        action_button(p, CLOSE_BUTTON, t!(tr, "help.close"), t!(tr, "mcp.close")).on_press(close);

    match active_variant(v) {
        McpBarVariant::PillPopover => {
            let content = col()
                .key("body")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .shrink_by(0.0)
                        .gap(12.0)
                        .child(connected_agents_section(p, v, tr))
                        .child(setup_tabs_section::<S>(p, v, tr, panel))
                        .child(troubleshooting_section(p, tr)),
                );
            Some(
                col()
                    .key(PANEL)
                    .role("dialog")
                    .label(t!(tr, "mcp.panel_title"))
                    .modal_tx(true, close)
                    .key_layer(mcp_panel_key::<S>)
                    .w(510.0)
                    .max_w_frac(0.95)
                    .max_h_frac(0.82)
                    .padding(16.0)
                    .gap(12.0)
                    .radius(10.0)
                    .fill(p.sidebar)
                    .border(1.0, p.hairline)
                    .shadow(6.0, 20.0, p.backdrop)
                    .anchored_fit(TRIGGER, Side::Top, Align::Start, 6.0)
                    .child(dialog_header(p, t!(tr, "mcp.panel_title"), close_btn, true))
                    .child(content),
            )
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::InlineBarModal => {
            let tabs = McpSetupClient::ALL.into_iter().map(|client| {
                let selected = panel.client == client;
                let label = client.name(tr);
                let tab = row()
                    .key(client.key())
                    .role("tab")
                    .label(label)
                    .checked(selected)
                    .h(32.0)
                    .px(10.0)
                    .radius(6.0)
                    .center_y()
                    .fill(if selected { p.active_row } else { p.raised })
                    .hover(if selected { p.active_row } else { p.hairline })
                    .focus_ring(2.0, -2.0, p.accent)
                    .on_press(move |s: &mut S| {
                        if let Some(ActiveOverlay::McpPanel(st)) = &mut s.view_state_mut().overlay {
                            st.client = client;
                        }
                    })
                    .child(
                        text(label)
                            .key("label")
                            .font(if selected { BODY_STRONG } else { BODY })
                            .color(p.text)
                            .truncate()
                            .a11y_hidden(),
                    );
                if v.narrow_window { tab } else { tab.w_full() }
            });
            let client_rail = if v.narrow_window {
                row().w_full().flex_wrap().gap(4.0).children(tabs)
            } else {
                col().w(136.0).gap(4.0).children(tabs)
            }
            .key("mcp-client-tabs")
            .role("tablist")
            .shrink_by(0.0);
            let detail_pane = col()
                .key("detail")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .shrink_by(0.0)
                        .gap(12.0)
                        .child(connected_agents_section(p, v, tr))
                        .child(binary_path_row::<S>(p, v, tr, panel))
                        .child(client_snippet_box::<S>(
                            p,
                            v,
                            tr,
                            panel.client,
                            panel.copied,
                        ))
                        .child(troubleshooting_section(p, tr)),
                );
            let (parts, detail_pane) = if v.narrow_window {
                (col().gap(10.0), detail_pane.w_full())
            } else {
                (row().gap(14.0), detail_pane.h_full())
            };
            let card = modal_card(
                p,
                PANEL,
                t!(tr, "mcp.panel_title"),
                14.0,
                |s: &mut S| s.view_state_mut().close_overlay(),
                mcp_panel_key::<S>,
            )
            .w_full()
            .max_w(600.0)
            .h(500.0)
            .max_h_frac(0.86)
            .child(dialog_header(p, t!(tr, "mcp.panel_title"), close_btn, true))
            .child(
                parts
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(client_rail)
                    .child(detail_pane),
            );
            Some(modal_backdrop(p, "mcp-backdrop").child(card))
        }
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        McpBarVariant::StripDrawer => {
            let cards = McpSetupClient::ALL
                .into_iter()
                .map(|client| client_snippet_box::<S>(p, v, tr, client, panel.copied));
            let body = col()
                .key("body")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .shrink_by(0.0)
                        .gap(12.0)
                        .child(connected_agents_section(p, v, tr))
                        .child(binary_path_row::<S>(p, v, tr, panel))
                        .child(
                            text(t!(tr, "mcp.setup_subtitle"))
                                .key("subtitle")
                                .font(SMALL)
                                .color(p.text_muted)
                                .wrap(),
                        )
                        .children(cards)
                        .child(troubleshooting_section(p, tr)),
                );
            Some(
                col()
                    .key(PANEL)
                    .role("dialog")
                    .label(t!(tr, "mcp.panel_title"))
                    .modal_tx(true, close)
                    .key_layer(mcp_panel_key::<S>)
                    .w(640.0)
                    .max_w_frac(0.96)
                    .max_h_frac(0.76)
                    .padding(16.0)
                    .gap(12.0)
                    .radius(10.0)
                    .fill(p.sidebar)
                    .border(1.0, p.hairline)
                    .shadow(6.0, 22.0, p.backdrop)
                    .anchored_fit("status-bar", Side::Top, Align::Start, 4.0)
                    .child(dialog_header(p, t!(tr, "mcp.panel_title"), close_btn, true))
                    .child(body),
            )
        }
    }
}

fn connected_agents_section(p: &Palette, v: &PiluzViewState, tr: Tr) -> El {
    let clients = &v.shared.mcp_clients;
    let section = col().key("connected-agents").w_full().gap(6.0).child(
        text(t!(tr, "mcp.connected_title"))
            .key("heading")
            .font(SECTION)
            .color(p.text_faint),
    );
    if clients.is_empty() {
        return section.child(
            col()
                .key("empty-agents")
                .w_full()
                .padding(10.0)
                .gap(4.0)
                .radius(6.0)
                .fill(p.raised)
                .border(1.0, p.hairline)
                .child(
                    text(t!(tr, "mcp.no_agents"))
                        .key("title")
                        .font(BODY_STRONG)
                        .color(p.text),
                )
                .child(
                    text(t!(tr, "mcp.no_agents_panel_hint"))
                        .key("hint")
                        .font(SMALL)
                        .color(p.text_muted)
                        .wrap(),
                ),
        );
    }
    section.children(
        clients
            .iter()
            .enumerate()
            .map(|(i, client)| hover_agent_row(p, v, tr, i, client)),
    )
}

fn binary_path_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    tr: Tr,
    panel: &McpPanelState,
) -> El {
    let path = v.shared.mcp_binary_path.clone();
    let copied = panel.copied == Some(McpCopyTarget::BinaryPath);
    let copy_word = if copied {
        t!(tr, "mcp.copied")
    } else {
        t!(tr, "mcp.copy")
    };
    let copy_btn = small_button(
        p,
        "mcp-copy-binary",
        copy_word,
        &name_for(copy_word, t!(tr, "mcp.binary_path")),
        false,
    )
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        tx.copy(v.shared.mcp_binary_path.clone());
        if let Some(ActiveOverlay::McpPanel(st)) = &mut v.overlay {
            st.copied = Some(McpCopyTarget::BinaryPath);
        }
    });
    col()
        .key("binary-path")
        .w_full()
        .gap(4.0)
        .child(
            text(t!(tr, "mcp.binary_path"))
                .key("label")
                .font(SECTION)
                .color(p.text_faint),
        )
        .child(
            row()
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(6.0)
                .center_y()
                .fill(p.code_bg)
                .border(1.0, p.hairline)
                .child(
                    text(path)
                        .key("value")
                        .font(MONO_SMALL)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(copy_btn),
        )
}

fn setup_tabs_section<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    tr: Tr,
    panel: &McpPanelState,
) -> El {
    let tabs = row()
        .key("mcp-client-tabs")
        .role("tablist")
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .children(McpSetupClient::ALL.into_iter().map(|client| {
            let selected = panel.client == client;
            let label = client.name(tr);
            el().key(client.key())
                .role("tab")
                .label(label)
                .checked(selected)
                .h(26.0)
                .min_w(24.0)
                .px(10.0)
                .radius(6.0)
                .center()
                .fill(if selected { p.accent } else { p.raised })
                .hover(if selected { p.accent } else { p.hairline })
                .focus_ring(2.0, -2.0, p.accent)
                .on_press(move |s: &mut S| {
                    if let Some(ActiveOverlay::McpPanel(st)) = &mut s.view_state_mut().overlay {
                        st.client = client;
                    }
                })
                .child(
                    text(label)
                        .key("label")
                        .font(SMALL)
                        .color(if selected { p.accent_text } else { p.text })
                        .a11y_hidden(),
                )
        }));
    col()
        .key("setup")
        .w_full()
        .gap(8.0)
        .child(
            text(t!(tr, "mcp.setup_title"))
                .key("title")
                .font(HEADING)
                .color(p.text),
        )
        .child(
            text(t!(tr, "mcp.setup_subtitle"))
                .key("subtitle")
                .font(SMALL)
                .color(p.text_muted)
                .wrap(),
        )
        .child(binary_path_row::<S>(p, v, tr, panel))
        .child(tabs)
        .child(client_snippet_box::<S>(
            p,
            v,
            tr,
            panel.client,
            panel.copied,
        ))
}

fn client_snippet_box<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    tr: Tr,
    client: McpSetupClient,
    copied_target: Option<McpCopyTarget>,
) -> El {
    let snippet = client.snippet(&v.shared.mcp_binary_path);
    let copied = copied_target == Some(McpCopyTarget::Client(client));
    let copy_word = if copied {
        t!(tr, "mcp.copied")
    } else {
        t!(tr, "mcp.copy")
    };
    let client_name = client.name(tr);
    let copy_btn = row()
        .key(client.copy_key())
        .role("button")
        .label(name_for(copy_word, client_name))
        .h(24.0)
        .min_w(24.0)
        .px(8.0)
        .gap(4.0)
        .radius(5.0)
        .center_y()
        .fill(p.raised)
        .hover(p.hairline)
        .border(1.0, p.hairline)
        .focus_ring(2.0, -2.0, p.accent)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            tx.copy(client.snippet(&v.shared.mcp_binary_path));
            if let Some(ActiveOverlay::McpPanel(st)) = &mut v.overlay {
                st.copied = Some(McpCopyTarget::Client(client));
            }
        })
        .child(
            icon(if copied { &CHECK } else { &COPY }, 12.0)
                .key("icon")
                .color(if copied { p.online } else { p.text_muted })
                .a11y_hidden(),
        )
        .child(
            text(copy_word)
                .key("label")
                .font(SMALL)
                .color(p.text)
                .a11y_hidden(),
        );
    col()
        .key(format!("snippet-{}", client.key()))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(8.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text(client.hint(tr))
                        .key("hint")
                        .font(SMALL)
                        .color(p.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(copy_btn),
        )
        .child(
            el().key("code")
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .radius(6.0)
                .fill(p.code_bg)
                .child(
                    text(snippet)
                        .key("text")
                        .w_full()
                        .min_w(0.0)
                        .font(MONO_SMALL)
                        .color(p.text)
                        .wrap(),
                ),
        )
}

fn troubleshooting_section(p: &Palette, tr: Tr) -> El {
    let hint_line = |key: &'static str, body: &'static str| {
        text(body).key(key).font(SMALL).color(p.text_muted).wrap()
    };
    col()
        .key("troubleshooting")
        .w_full()
        .padding(10.0)
        .gap(4.0)
        .radius(6.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
        .child(
            text(t!(tr, "mcp.troubleshooting_title"))
                .key("title")
                .font(SECTION)
                .color(p.text_faint),
        )
        .child(hint_line("signin", t!(tr, "mcp.troubleshooting_signin")))
        .child(hint_line("restart", t!(tr, "mcp.troubleshooting_restart")))
        .child(hint_line("path", t!(tr, "mcp.troubleshooting_path")))
}
