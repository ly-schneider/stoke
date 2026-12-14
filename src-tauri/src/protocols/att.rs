use tauri::http::{Response, StatusCode};

use super::{download, image, status};
use crate::core::Core;
use crate::net::validate_image;
use crate::paths::file_inside;

/// Serves a cached attachment. Verified images are served as images (for `cid:` references in
/// the mail iframe); everything else as an inert download, whatever MIME type the mail claimed.
pub async fn serve(core: &Core, id: &str) -> Response<Vec<u8>> {
    let Ok(id) = id.parse::<i64>() else {
        return status(StatusCode::NOT_FOUND);
    };
    let record = match core.store.attachment_get(id) {
        Ok(r) => r,
        Err(_) => return status(StatusCode::NOT_FOUND),
    };
    let Some(path) = record
        .local_path
        .as_deref()
        .and_then(|p| file_inside(p.as_ref(), &core.paths.attachments()))
    else {
        return status(StatusCode::NOT_FOUND);
    };
    if stoke_sync::quarantine_attachment(&path).is_err() {
        return status(StatusCode::NOT_FOUND);
    }
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return status(StatusCode::NOT_FOUND);
    };
    match validate_image(&bytes, None) {
        Ok(info) => image(info.mime, bytes, "private, max-age=86400"),
        Err(_) => download(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestApp, inbox_message};
    use stoke_core::AttachmentInput;
    use tauri::http::header::CONTENT_TYPE;

    fn attachment(app: &TestApp, uid: u32, filename: &str, mime: &str) -> i64 {
        let mut msg = inbox_message(uid, "Anhang", "anna@example.org");
        msg.attachments = Some(vec![AttachmentInput {
            part_id: Some("2".into()),
            filename: filename.into(),
            mime: mime.into(),
            size: 10,
            inline: false,
            content_id: None,
        }]);
        let report = app.core.store.messages_upsert(app.inbox, &[msg]).unwrap();
        let rec = app.core.store.message_get(report.inserted[0].id).unwrap();
        rec.attachments[0].attachment.id
    }

    #[tokio::test]
    async fn serves_cached_images_as_images_and_the_rest_inert() {
        let app = TestApp::new();
        let png = attachment(&app, 1, "bild.png", "image/png");
        let path = app.core.paths.attachments().join("bild.png");
        std::fs::write(&path, crate::demo::solid_png(10, 10, [1, 2, 3])).unwrap();
        app.core
            .store
            .attachment_set_local_path(png, Some(path.to_str().unwrap()))
            .unwrap();
        let resp = serve(&app.core, &png.to_string()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[CONTENT_TYPE], "image/png");

        let html = attachment(&app, 2, "seite.png", "image/png");
        let path = app.core.paths.attachments().join("seite.png");
        std::fs::write(&path, "<script>alert(1)</script>").unwrap();
        app.core
            .store
            .attachment_set_local_path(html, Some(path.to_str().unwrap()))
            .unwrap();
        let resp = serve(&app.core, &html.to_string()).await;
        assert_eq!(resp.headers()[CONTENT_TYPE], "application/octet-stream");
    }

    #[tokio::test]
    async fn refuses_missing_files_and_files_outside_the_cache() {
        let app = TestApp::new();
        let id = attachment(&app, 1, "a.pdf", "application/pdf");
        assert_eq!(
            serve(&app.core, &id.to_string()).await.status(),
            StatusCode::NOT_FOUND
        );

        let outside = app.dir.path().join("geheim.txt");
        std::fs::write(&outside, "nicht ausliefern").unwrap();
        app.core
            .store
            .attachment_set_local_path(id, Some(outside.to_str().unwrap()))
            .unwrap();
        assert_eq!(
            serve(&app.core, &id.to_string()).await.status(),
            StatusCode::NOT_FOUND
        );

        let sneaky = app.core.paths.attachments().join("../../geheim.txt");
        app.core
            .store
            .attachment_set_local_path(id, Some(sneaky.to_str().unwrap()))
            .unwrap();
        assert_eq!(
            serve(&app.core, &id.to_string()).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serve(&app.core, "abc").await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serve(&app.core, "999").await.status(),
            StatusCode::NOT_FOUND
        );
    }
}
