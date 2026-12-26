//! The marks of browser sign-in providers, for the login form's buttons.

use rune::Icon;

use crate::state::SsoMethodItem;

static GOOGLE: Icon = Icon {
    name: "piluz-sso-google",
    view: 48.0,
    body: concat!(
        r##"<path fill="#EA4335" d="M24 9.5c3.54 0 6.71 1.22 9.21 3.6l6.85-6.85C35.9 2.38 30.47 0 24 0 14.62 0 6.51 5.38 2.56 13.22l7.98 6.19C12.43 13.72 17.74 9.5 24 9.5z"/>"##,
        r##"<path fill="#4285F4" d="M46.98 24.55c0-1.57-.15-3.09-.38-4.55H24v9.02h12.94c-.58 2.96-2.26 5.48-4.78 7.18l7.73 6c4.51-4.18 7.09-10.36 7.09-17.65z"/>"##,
        r##"<path fill="#FBBC05" d="M10.53 28.59c-.48-1.45-.76-2.99-.76-4.59s.27-3.14.76-4.59l-7.98-6.19C.92 16.46 0 20.12 0 24c0 3.88.92 7.54 2.56 10.78l7.97-6.19z"/>"##,
        r##"<path fill="#34A853" d="M24 48c6.48 0 11.93-2.13 15.89-5.81l-7.73-6c-2.15 1.45-4.92 2.3-8.16 2.3-6.26 0-11.57-4.22-13.47-9.91l-7.98 6.19C6.51 42.62 14.62 48 24 48z"/>"##,
    ),
};

/// `mark-github-16.svg` of Primer Octicons, under the MIT License (see `THIRD_PARTY_NOTICES.md`).
static GITHUB: Icon = Icon {
    name: "piluz-sso-github",
    view: 16.0,
    body: r#"<path fill="currentColor" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8z"/>"#,
};

static GITLAB: Icon = Icon {
    name: "piluz-sso-gitlab",
    view: 36.0,
    body: concat!(
        r##"<path fill="#E24329" d="M2 14l9.38 9v-9l-4-12.28c-.205-.632-1.176-.632-1.38 0z"/>"##,
        r##"<path fill="#E24329" d="M34 14l-9.38 9v-9l4-12.28c.205-.632 1.176-.632 1.38 0z"/>"##,
        r##"<path fill="#E24329" d="M18 34.38L3 14h30z"/>"##,
        r##"<path fill="#FC6D26" d="M18 34.38L11.38 14H2l4 11z"/>"##,
        r##"<path fill="#FC6D26" d="M18 34.38L24.62 14H34l-4 11z"/>"##,
        r##"<path fill="#FCA326" d="M2 14L.1 20.16c-.18.565 0 1.2.5 1.56l17.42 12.66z"/>"##,
        r##"<path fill="#FCA326" d="M34 14l1.9 6.16c.18.565 0 1.2-.5 1.56L18 34.38z"/>"##,
    ),
};

static MICROSOFT: Icon = Icon {
    name: "piluz-sso-microsoft",
    view: 21.0,
    body: concat!(
        r##"<rect x="1" y="1" width="9" height="9" fill="#F25022"/>"##,
        r##"<rect x="11" y="1" width="9" height="9" fill="#7FBA00"/>"##,
        r##"<rect x="1" y="11" width="9" height="9" fill="#00A4EF"/>"##,
        r##"<rect x="11" y="11" width="9" height="9" fill="#FFB900"/>"##,
    ),
};

static APPLE: Icon = Icon {
    name: "piluz-sso-apple",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.039 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.156-1.688 1.636-3.325 1.662-3.415-.039-.013-3.182-1.221-3.22-4.857-.026-3.04 2.48-4.494 2.597-4.559-1.429-2.09-3.623-2.324-4.39-2.376-2-.156-3.675 1.09-4.61 1.09zM15.53 3.83c.843-1.012 1.4-2.427 1.245-3.83-1.207.052-2.662.805-3.532 1.818-.78.896-1.454 2.338-1.273 3.714 1.338.104 2.715-.688 3.559-1.701"/>"#,
};

static DISCORD: Icon = Icon {
    name: "piluz-sso-discord",
    view: 24.0,
    body: r##"<path fill="#5865F2" d="M20.317 4.3698a19.7913 19.7913 0 0 0-4.8851-1.5152.0741.0741 0 0 0-.0785.0371c-.211.3753-.4447.8648-.6083 1.2495-1.8447-.2762-3.68-.2762-5.4868 0-.1636-.3933-.4058-.8742-.6177-1.2495a.077.077 0 0 0-.0785-.037 19.7363 19.7363 0 0 0-4.8852 1.515.0699.0699 0 0 0-.0321.0277C.5334 9.0458-.319 13.5799.0992 18.0578a.0824.0824 0 0 0 .0312.0561c2.0528 1.5076 4.0413 2.4228 5.9929 3.0294a.0777.0777 0 0 0 .0842-.0276c.4616-.6304.8731-1.2952 1.226-1.9942a.076.076 0 0 0-.0416-.1057c-.6528-.2476-1.2743-.5495-1.8722-.8923a.077.077 0 0 1-.0076-.1277c.1258-.0943.2517-.1923.3718-.2914a.0743.0743 0 0 1 .0776-.0105c3.9278 1.7933 8.18 1.7933 12.0614 0a.0739.0739 0 0 1 .0785.0095c.1202.099.246.1981.3728.2924a.077.077 0 0 1-.0066.1276 12.2986 12.2986 0 0 1-1.873.8914.0766.0766 0 0 0-.0407.1067c.3604.698.7719 1.3628 1.225 1.9932a.076.076 0 0 0 .0842.0286c1.961-.6067 3.9495-1.5219 6.0023-3.0294a.077.077 0 0 0 .0313-.0552c.5004-5.177-.8382-9.6739-3.5485-13.6604a.061.061 0 0 0-.0312-.0286zM8.02 15.3312c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9555-2.4189 2.157-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.9555 2.4189-2.1569 2.4189zm7.9748 0c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9554-2.4189 2.1569-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.946 2.4189-2.1568 2.4189z"/>"##,
};

/// A key, for SAML, OpenID Connect, and every provider without a mark here.
static KEY: Icon = Icon {
    name: "piluz-sso-key",
    view: 16.0,
    body: r#"<path d="M8 10.75a2.75 2.75 0 1 1-5.5 0a2.75 2.75 0 1 1 5.5 0M7.2 8.8L13.25 2.75M10.75 5.25L13 7.5" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// The words that name a provider.
static PROVIDERS: [(&str, &Icon); 9] = [
    ("google", &GOOGLE),
    ("github", &GITHUB),
    ("gitlab", &GITLAB),
    ("azure", &MICROSOFT),
    // Zulip's name for Microsoft Entra ID.
    ("azuread", &MICROSOFT),
    ("microsoft", &MICROSOFT),
    ("entra", &MICROSOFT),
    ("apple", &APPLE),
    ("discord", &DISCORD),
];

/// The provider's mark for `method`, found by the server's name for it, such as
/// `azuread-oauth2`, and then by the name on its button.
pub(crate) fn sso_icon(method: &SsoMethodItem) -> &'static Icon {
    [&method.name, &method.display_name]
        .into_iter()
        .find_map(|name| provider(name))
        .unwrap_or(&KEY)
}

fn provider(name: &str) -> Option<&'static Icon> {
    let mut words = name.split(|c: char| !c.is_ascii_alphanumeric());
    words.find_map(|word| {
        let (_, icon) = PROVIDERS
            .iter()
            .find(|(key, _)| word.eq_ignore_ascii_case(key))?;
        Some(*icon)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon_for(name: &str, display_name: &str) -> &'static str {
        let method = SsoMethodItem {
            name: name.to_owned(),
            display_name: display_name.to_owned(),
            login_url: "https://chat.example.org/login".to_owned(),
        };
        sso_icon(&method).name
    }

    /// Rune draws nothing for an icon it cannot read, so each one is read and filled here.
    #[test]
    fn every_mark_is_valid_and_fills_its_box() {
        let icons: std::collections::BTreeMap<_, _> = PROVIDERS
            .iter()
            .map(|(_, icon)| *icon)
            .chain([&KEY])
            .map(|icon| (icon.name, icon))
            .collect();
        assert_eq!(icons.len(), 7);
        for (name, icon) in icons {
            assert_eq!(icon.view_box(), Some([0.0, 0.0, icon.view, icon.view]));
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {0} {0}" width="{0}" height="{0}">{1}</svg>"#,
                icon.view, icon.body
            );
            let options = rune::SvgRasterOptions::new(64);
            let drawn = rune::svg_rgba_with_options(svg.as_bytes(), &options);
            let (w, h, rgba) = drawn.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(w, h, "{name}");
            let inked: Vec<(u32, u32)> = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|(x, y)| rgba[((y * w + x) * 4 + 3) as usize] > 128)
                .collect();
            // At least a tenth of the box, and most of its height, whichever way it is off.
            assert!(inked.len() as u32 * 10 > w * h, "{name}: {}", inked.len());
            let rows = inked.iter().map(|(_, y)| *y);
            let (top, bottom) = (rows.clone().min(), rows.max());
            let height = bottom.zip(top).map_or(0, |(b, t)| b - t + 1);
            assert!(height * 10 >= h * 7, "{name}: {height} of {h}");
        }
    }

    #[test]
    fn methods_get_the_mark_of_their_provider() {
        for (name, display_name, icon) in [
            ("google", "Google", "google"),
            ("github", "GitHub", "github"),
            ("gitlab", "GitLab", "gitlab"),
            ("azuread", "AzureAD", "microsoft"),
            ("azuread-oauth2", "Company login", "microsoft"),
            ("apple", "Apple", "apple"),
            ("discord", "Discord", "discord"),
            ("GitHub", "", "github"),
            // The button's name decides only when the server's says nothing.
            ("saml:idp", "Google Workspace", "google"),
            ("oidc:corp", "Microsoft", "microsoft"),
            ("oidc:corp", "Entra ID", "microsoft"),
            ("github", "Google", "github"),
            ("saml:okta", "SAML SSO", "key"),
            ("openid_connect", "OpenID Connect", "key"),
            ("remoteuser/sso", "SSO", "key"),
            ("saml:pineapple", "Pineapple Inc.", "key"),
            ("azure", "", "microsoft"),
            ("microsoft", "", "microsoft"),
            ("entra", "", "microsoft"),
            ("oidc:google", "Company login", "google"),
            // Companies whose names only start like a provider's.
            ("saml:entrata", "Entrata", "key"),
            ("saml:idp", "Applebee's", "key"),
            ("saml:discordia", "Googleplex", "key"),
            ("", "", "key"),
        ] {
            assert_eq!(
                icon_for(name, display_name),
                format!("piluz-sso-{icon}"),
                "{name:?} {display_name:?}"
            );
        }
    }
}
