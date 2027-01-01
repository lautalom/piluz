//! Icons of the sidebar header, the menus, and the message actions.

use rune::Icon;

macro_rules! line_icon {
    ($name:ident, $id:literal, $body:literal) => {
        pub(crate) static $name: Icon = Icon {
            name: $id,
            view: 16.0,
            body: concat!(
                r#"<g stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

line_icon!(
    PANEL,
    "piluz-panel",
    r#"<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M6 3V13"/>"#
);
line_icon!(
    CHEVRON_DOWN,
    "piluz-chevron-down",
    r#"<path d="M4.5 6.25L8 9.75L11.5 6.25"/>"#
);
line_icon!(
    COLLAPSE_ALL,
    "piluz-collapse-all",
    r#"<path d="M4.5 2.75L8 6.25L11.5 2.75M4.5 13.25L8 9.75L11.5 13.25"/>"#
);
line_icon!(
    EXPAND_ALL,
    "piluz-expand-all",
    r#"<path d="M4.5 6.25L8 2.75L11.5 6.25M4.5 9.75L8 13.25L11.5 9.75"/>"#
);
line_icon!(
    INFO,
    "piluz-info",
    r#"<circle cx="8" cy="8" r="5.75"/><path d="M8 7.5V11M8 5.25V5.26"/>"#
);
line_icon!(
    LOCK,
    "piluz-lock",
    r#"<rect x="3.5" y="7" width="9" height="6.5" rx="1.5"/><path d="M5.5 7V5.25a2.5 2.5 0 0 1 5 0V7"/>"#
);
line_icon!(
    CHECK,
    "piluz-check",
    r#"<path d="M3.5 8.5L6.5 11.5L12.5 4.75"/>"#
);
line_icon!(
    STAR,
    "piluz-star",
    r#"<path d="M8 2.25L9.7 5.85L13.6 6.35L10.75 9.05L11.5 12.95L8 11.05L4.5 12.95L5.25 9.05L2.4 6.35L6.3 5.85Z"/>"#
);
line_icon!(
    REACT,
    "piluz-react",
    r#"<circle cx="7" cy="9" r="5"/><path d="M5 10.5Q7 12.25 9 10.5M5.4 7.6V7.7M8.6 7.6V7.7M13 1.5V5.5M11 3.5H15"/>"#
);
line_icon!(
    QUOTE,
    "piluz-quote",
    r#"<path d="M6 4L2.5 7.5L6 11M2.5 7.5H9.5Q13.5 7.5 13.5 12.5"/>"#
);
line_icon!(
    COPY,
    "piluz-copy",
    r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V4Q10.5 2.5 9 2.5H4Q2.5 2.5 2.5 4V9Q2.5 10.5 4 10.5H5.5"/>"#
);
line_icon!(
    NEW_WINDOW,
    "piluz-new-window",
    r#"<path d="M7 3.5H4Q2.5 3.5 2.5 5V12Q2.5 13.5 4 13.5H11Q12.5 13.5 12.5 12V9M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5"/>"#
);
line_icon!(
    PENCIL,
    "piluz-pencil",
    r#"<path d="M10.75 2.75L13.25 5.25L5.5 13H3V10.5ZM9.25 4.25L11.75 6.75"/>"#
);
line_icon!(
    TRASH,
    "piluz-trash",
    r#"<path d="M2.75 4.25H13.25M6 4.25V2.75H10V4.25M4.25 4.25L4.75 13.25H11.25L11.75 4.25M6.75 6.75V10.75M9.25 6.75V10.75"/>"#
);

line_icon!(
    SEARCH,
    "piluz-search",
    r#"<circle cx="7" cy="7" r="4.5"/><path d="M10.25 10.25L13.5 13.5"/>"#
);

line_icon!(
    NOT_SENT,
    "piluz-not-sent",
    r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 5V8.5M8 10.9V11"/>"#
);

line_icon!(
    HASH,
    "piluz-hash",
    r#"<path d="M6.5 2.75L5.25 13.25M10.75 2.75L9.5 13.25M3 6H13.25M2.75 10H13"/>"#
);

line_icon!(
    AUTO,
    "piluz-auto",
    r#"<circle cx="8" cy="8" r="5.5" stroke-dasharray="2.2 2.1"/>"#
);

line_icon!(
    NO_MARKER,
    "piluz-no-marker",
    r#"<circle cx="8" cy="8" r="5.5"/><path d="M4.2 11.8L11.8 4.2"/>"#
);

pub(crate) static DIAMOND: Icon = Icon {
    name: "piluz-diamond",
    view: 16.0,
    body: r#"<path d="M8 1.5L14.5 8L8 14.5L1.5 8Z" fill="currentColor" stroke="currentColor" stroke-width="1" stroke-linejoin="round"/>"#,
};

pub(crate) static STAR_FILLED: Icon = Icon {
    name: "piluz-star-filled",
    view: 16.0,
    body: r#"<path d="M8 2.25L9.7 5.85L13.6 6.35L10.75 9.05L11.5 12.95L8 11.05L4.5 12.95L5.25 9.05L2.4 6.35L6.3 5.85Z" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>"#,
};

pub(crate) static DOTS: Icon = Icon {
    name: "piluz-dots",
    view: 16.0,
    body: r#"<circle cx="3.5" cy="8" r="1.25" fill="currentColor"/><circle cx="8" cy="8" r="1.25" fill="currentColor"/><circle cx="12.5" cy="8" r="1.25" fill="currentColor"/>"#,
};
