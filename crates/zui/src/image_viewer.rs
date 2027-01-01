//! An uploaded image over the window, as large as it fits.

use rune::{Direction, El, el, row, text};

use crate::composer::action_button;
use crate::i18n::t;
use crate::intent::HostIntent;
use crate::media::MediaPlaceholder;
use crate::render_doc::fit_within;
use crate::shortcuts::layer_key;
use crate::state::{DownloadNotice, HasViewState, PiluzViewState};
use crate::theme::{BODY, Palette, SMALL};
use crate::view::{modal_backdrop, modal_card};

/// What the card and its header take from the window around the image.
const MARGIN: (f32, f32) = (74.0, 114.0);

pub(crate) fn image_viewer<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    window: (f32, f32),
) -> Option<El> {
    let viewer = v.image_viewer()?;
    let tr = v.tr();
    let close = |s: &mut S| {
        let v = s.view_state_mut();
        if v.shared.download_notice.is_some() {
            v.push_intent(HostIntent::DismissDownloadNotice);
        }
        v.close_overlay();
    };
    let full = viewer.full.clone();
    let save_url = full.clone();
    let save = action_button(
        p,
        "image-viewer-save",
        t!(tr, "image.save"),
        t!(tr, "image.save"),
    )
    .on_press(move |s: &mut S| {
        s.view_state_mut()
            .push_intent(HostIntent::DownloadUpload(save_url.clone()));
    });
    let browser = action_button(
        p,
        "image-viewer-browser",
        t!(tr, "image.open_in_browser"),
        t!(tr, "image.open_in_browser"),
    )
    .on_press(move |s: &mut S| {
        s.view_state_mut()
            .push_intent(HostIntent::OpenUrl(full.clone()));
    });
    let status = v.shared.download_notice.as_ref().map(|notice| {
        let (msg, color) = match notice {
            DownloadNotice::Saved { file_name } => (
                t!(tr, "image.saved", file = file_name.as_str()),
                p.text_muted,
            ),
            DownloadNotice::Failed => (t!(tr, "image.save_failed").to_owned(), p.danger),
        };
        text(msg)
            .key("image-viewer-download-status")
            .role("status")
            .font(SMALL)
            .color(color)
            .shrink_by(0.0)
    });
    let header = row()
        .key("header")
        .w_full()
        .shrink_by(0.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            text(viewer.alt.clone())
                .key("title")
                .font(BODY)
                .color(p.text)
                .dir(Direction::Auto)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            row()
                .key("actions")
                .shrink_by(0.0)
                .gap(8.0)
                .children(status)
                .child(save)
                .child(browser)
                .child(
                    action_button(p, "image-viewer-close", "\u{d7}", t!(tr, "image.close"))
                        .on_press(close),
                ),
        );
    let room = (
        (window.0 - MARGIN.0).max(1.0),
        (window.1 - MARGIN.1).max(1.0),
    );
    let pixels = v
        .media
        .pixels(&viewer.full)
        .or_else(|| v.media.pixels(&viewer.preview));
    let image = match pixels {
        Some(px) => {
            // The size of the upload, so that the image does not grow when it replaces the preview.
            let (w, h) = v
                .media
                .dimensions(&viewer.full)
                .or(viewer.dimensions)
                .unwrap_or_else(|| px.size());
            let (w, h) = fit_within(w as f32, h as f32, room);
            el().key("pixels")
                .size(w, h)
                .role("img")
                .label(viewer.alt.clone())
                .pixels(px)
        }
        None => text(match v.media.placeholder(&viewer.full) {
            Some(MediaPlaceholder::Unavailable) => t!(tr, "doc.image_unavailable"),
            Some(MediaPlaceholder::External) => t!(tr, "doc.external_image"),
            None => t!(tr, "doc.loading_image"),
        })
        .key("loading")
        .font(SMALL)
        .color(p.text_muted),
    };
    Some(
        modal_backdrop(p, "image-viewer-backdrop").child(
            modal_card(
                p,
                "image-viewer",
                t!(tr, "doc.image"),
                10.0,
                close,
                layer_key::<S>,
            )
            .min_w((window.0 - 32.0).clamp(1.0, 280.0))
            .max_w((window.0 - 32.0).max(1.0))
            .child(header)
            .child(el().key("frame").w_full().center().child(image)),
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rune::{Key, Pixels};
    use zmodel::MessageId;
    use zrender::{Block, RenderDoc};

    use super::*;
    use crate::media::MediaSlot;
    use crate::overlay::{ActiveOverlay, ImageViewerState};
    use crate::tests::{frames, runtime};

    /// The demo Conversation with one message, which shows `thumbnail` as a link to `target`.
    fn showing_an_image(target: &str) -> PiluzViewState {
        let mut view = PiluzViewState::demo_rich();
        view.conversation.messages.truncate(1);
        view.insert_media(
            "thumbnail".to_owned(),
            Pixels::from_rgba(160, 100, vec![0; 160 * 100 * 4]),
            0,
        );
        for message in &mut view.conversation.messages {
            message.id = MessageId(1);
            message.body = Arc::new(RenderDoc {
                blocks: vec![Block::Image {
                    src: "thumbnail".to_owned(),
                    href: Some(target.to_owned()),
                    alt: "photo".to_owned(),
                    dimensions: Some((1600, 1000)),
                    placeholder: false,
                }],
            });
        }
        view
    }

    #[test]
    fn an_upload_opens_over_the_window_until_escape() {
        let realm = showing_an_image("").realm_url;
        let upload = format!("{}/user_uploads/1/photo.png", realm.trim_end_matches('/'));
        let mut rt = runtime(showing_an_image(&upload));
        rt.click("m1/body/b0");
        frames(&mut rt, 2);
        assert!(rt.state.image_viewer().is_some());
        let wanted = rt.state.referenced_media_slots();
        assert!(wanted.contains(&(upload, MediaSlot::Viewer)), "{wanted:?}");

        rt.key(Key::Escape.into());
        frames(&mut rt, 2);
        assert!(rt.state.image_viewer().is_none());
    }

    #[test]
    fn an_image_that_links_elsewhere_does_not_open_here() {
        let mut rt = runtime(showing_an_image("https://example.com/page"));
        rt.click("m1/body/b0");
        frames(&mut rt, 2);
        assert!(rt.state.image_viewer().is_none());
        let intents = rt.state.drain_intents();
        assert!(
            intents.iter().any(
                |i| matches!(i, HostIntent::OpenUrl(url) if url == "https://example.com/page")
            ),
            "{intents:?}"
        );
    }

    #[test]
    fn closing_the_viewer_drops_the_upload_it_loaded() {
        let mut view = showing_an_image("full");
        view.open_overlay(ActiveOverlay::ImageViewer(ImageViewerState {
            preview: "thumbnail".to_owned(),
            full: "full".to_owned(),
            alt: "photo".to_owned(),
            dimensions: None,
        }));
        view.insert_media("full".to_owned(), Pixels::from_rgba(1, 1, vec![0; 4]), 0);
        view.close_overlay();
        assert!(!view.media.contains("full"));
        assert!(view.media.contains("thumbnail"));
    }

    #[test]
    fn save_button_queues_download_upload_and_shows_notice() {
        let realm = showing_an_image("").realm_url;
        let upload = format!("{}/user_uploads/1/photo.png", realm.trim_end_matches('/'));
        let mut rt = runtime(showing_an_image(&upload));
        rt.click("m1/body/b0");
        frames(&mut rt, 2);
        rt.state.drain_intents();

        rt.click("image-viewer-save");
        frames(&mut rt, 1);
        let intents = rt.state.drain_intents();
        assert!(
            intents
                .iter()
                .any(|i| matches!(i, HostIntent::DownloadUpload(u) if u == &upload)),
            "{intents:?}"
        );

        rt.state.shared.download_notice = Some(DownloadNotice::Saved {
            file_name: "photo.png".to_owned(),
        });
        crate::tests::settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.path.ends_with("image-viewer-download-status"))
        );
    }
}
