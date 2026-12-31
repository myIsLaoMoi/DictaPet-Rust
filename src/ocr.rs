//! DeepSeek's OCR tool accepts a single file, independently of the Files API.
use crate::{Error, check_status, client, read_body, request_response, validate_key};
use reqwest::multipart::{Form, Part};
use serde_json::Value;
use std::{fs::File, io::Read, path::PathBuf};

const ENDPOINT: &str = "https://api.deepseek.com/v1/tools/ocr";
const PURPOSE: &str = "text_recognition";
const MAX_FILE: u64 = 100 * 1024 * 1024;
const MAX_RESPONSE: usize = 32 * 1024 * 1024;
// In UTF-16 code units including CRLFs, the same limit as the native editor.
pub const EDIT_LIMIT: usize = 4 * 1024 * 1024;
const TOO_BIG: Error = Error::Ocr("文件超过 100 MiB，请压缩或拆分后再试。");
const INVALID: Error = Error::Ocr("未收到有效的逐页识别结果，请稍后重试。");
const UNREADABLE: Error = Error::Ocr("无法读取文件，请检查文件位置和读取权限。");
const TIMEOUT: Error = Error::Ocr("识别超时，请缩小选区或拆分文件后再试。");

pub enum Source {
    Region(tiny_skia::Pixmap),
    File(PathBuf),
}

pub struct Recognition {
    pub text: String,
    pub truncated: bool,
}

fn size_check(len: u64) -> Result<(), Error> {
    match len {
        0 => Err(Error::Ocr("文件为空，请重新选择。")),
        1..=MAX_FILE => Ok(()),
        _ => Err(TOO_BIG),
    }
}

impl Source {
    fn into_part(self) -> Result<Part, Error> {
        let (data, ext) = match self {
            Self::Region(image) => (
                image
                    .encode_png()
                    .map_err(|_| Error::Ocr("截图编码失败，请缩小选区。"))?,
                "png".into(),
            ),
            Self::File(path) => {
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(
                    ext.as_str(),
                    "pdf"
                        | "doc"
                        | "docx"
                        | "ppt"
                        | "pptx"
                        | "png"
                        | "jpg"
                        | "jpeg"
                        | "webp"
                        | "gif"
                        | "bmp"
                        | "tif"
                        | "tiff"
                ) {
                    return Err(Error::Ocr(
                        "请选择 PDF、Word、PowerPoint 或支持的图片文件。",
                    ));
                }
                let file = File::open(path).map_err(|_| UNREADABLE)?;
                let meta = file.metadata().map_err(|_| UNREADABLE)?;
                if !meta.is_file() {
                    return Err(UNREADABLE);
                }
                size_check(meta.len())?;
                let mut data = Vec::with_capacity(meta.len() as usize + 1);
                // Bound the read even if the file grows after the metadata check.
                file.take(MAX_FILE + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| UNREADABLE)?;
                size_check(data.len() as u64)?;
                if data.len() as u64 != meta.len() {
                    return Err(Error::Ocr("读取期间文件大小发生变化，请重新选择。"));
                }
                (data, ext)
            }
        };
        size_check(data.len() as u64)?;
        // Format is detected from content. Never send a local path or the original name.
        Ok(Part::bytes(data).file_name(format!("document.{ext}")))
    }
}

fn request(key: &str, file: Part) -> Result<reqwest::RequestBuilder, Error> {
    let form = Form::new().text("purpose", PURPOSE).part("file", file);
    Ok(client(190)?.post(ENDPOINT).bearer_auth(key).multipart(form))
}

pub async fn recognize(key: &str, source: Source) -> Result<Recognition, Error> {
    validate_key(key)?;
    log::info!(
        "ocr preparing source={}",
        match &source {
            Source::Region(_) => "screenshot",
            Source::File(_) => "file",
        }
    );
    let file = source.into_part()?;
    // Allow cancellation after a large read/PNG encode, before network I/O.
    tokio::task::yield_now().await;
    let response = request_response("ocr", request(key, file)?).await?;
    let status = response.status().as_u16();
    match status {
        408 => return Err(Error::Ocr("上传超时，请检查网络或选择较小的文件。")),
        413 => return Err(TOO_BIG),
        504 => return Err(TIMEOUT),
        400 | 200 => (),
        _ => check_status(status)?,
    }
    parse(status, &read_body(response, MAX_RESPONSE).await?)
}

fn service_error(message: &str) -> Error {
    if message.contains("password-protected") {
        Error::Ocr("文档设有打开密码，请移除密码后再识别。")
    } else if message.contains("more than 1000 pages") {
        Error::Ocr("文档超过 1,000 页，请拆分后再识别。")
    } else if message.contains("file is too large") {
        TOO_BIG
    } else if message.contains("did not finish") {
        TIMEOUT
    } else if message.contains("Failed to recognize the file") {
        Error::Ocr("无法解析文档或图片，请检查格式或转换后再试。")
    } else {
        Error::Ocr("DeepSeek 暂时无法识别，请检查文件或稍后重试。")
    }
}

fn plain_text(raw: &str) -> String {
    // Keep the text within ref, remove only coordinate metadata from box.
    let mut clean = String::new();
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once("<｜box｜>") {
        let Some((_, tail)) = after.split_once("<｜/box｜>") else {
            break;
        };
        clean.push_str(before);
        rest = tail;
    }
    clean.push_str(rest);
    clean.replace("<｜ref｜>", "").replace("<｜/ref｜>", "")
}

fn parse(status: u16, bytes: &[u8]) -> Result<Recognition, Error> {
    // Leading whitespace is the server heartbeat. Errors can also arrive with HTTP 200.
    let obj: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if status == 400 || !obj["error"].is_null() {
        return Err(service_error(
            obj["error"]["message"].as_str().unwrap_or(""),
        ));
    }
    let pages = obj["pages"].as_array().ok_or(INVALID)?;
    if obj["object"] != "ocr.result"
        || obj["purpose"] != PURPOSE
        || !(1..=1000).contains(&pages.len())
        || obj["page_count"] != pages.len()
    {
        return Err(INVALID);
    }
    let mut text = String::new();
    let mut truncated = false;
    for (index, page) in pages.iter().enumerate() {
        if page["index"] != index {
            return Err(INVALID);
        }
        match page["finish_reason"].as_str() {
            Some("stop") => (),
            Some("length") => truncated = true,
            _ => return Err(INVALID),
        }
        let raw = page["text"]
            .as_str()
            .filter(|s| !s.contains('\0'))
            .ok_or(INVALID)?;
        let clean = plain_text(raw);
        let page = clean.trim_matches(['\r', '\n']);
        if !page.trim().is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(page);
        }
    }
    if text.is_empty() {
        return Err(Error::Ocr("没有识别到文字，请选择更清晰的区域或文件。"));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.encode_utf16().count() + text.matches('\n').count() > EDIT_LIMIT {
        return Err(Error::Ocr("结果太长，无法完整显示，请将文档拆分后再识别。"));
    }
    log::info!("ocr recognized pages={} truncated={truncated}", pages.len());
    Ok(Recognition { text, truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn reply(pages: Value) -> Vec<u8> {
        let count = pages.as_array().unwrap().len();
        format!(
            "\n\n{}",
            json!({"object":"ocr.result","purpose":PURPOSE,"page_count":count,"pages":pages})
        )
        .into_bytes()
    }
    #[test]
    fn heartbeat_markup_and_multiple_pages() {
        let result=parse(200, &reply(json!([
            {"index":0,"finish_reason":"stop","text":"<｜ref｜>标题<｜/ref｜><｜box｜>[[52, 40, 948, 96]]<｜/box｜>\r\n正文"},
            {"index":1,"finish_reason":"stop","text":""},
            {"index":2,"finish_reason":"length","text":"第三页\n"}
        ]))).unwrap();
        assert_eq!(result.text, "标题\n正文\n\n第三页");
        assert!(result.truncated);
    }
    #[test]
    fn error_inside_success_status_and_bad_replies() {
        for status in [200, 400] {
            for (msg, expected) in [
                ("The file is password-protected", "密码"),
                ("OCR did not finish in time", "超时"),
                (
                    "Failed to recognize the file: the document has more than 1000 pages",
                    "1,000",
                ),
            ] {
                let response = json!({"error":{"message":msg}});
                assert!(
                    parse(status, response.to_string().as_bytes())
                        .err()
                        .unwrap()
                        .user_message()
                        .contains(expected)
                );
            }
        }
        for raw in [
            b"bad".to_vec(),
            b"{}".to_vec(),
            reply(json!([])),
            reply(json!([{"index":0,"text":"   ","finish_reason":"stop"}])),
            reply(json!([{"index":0,"text":"a\u{0}b","finish_reason":"stop"}])),
            reply(json!([{"index":2,"text":"ab","finish_reason":"stop"}])),
            reply(json!([{"index":0,"text":"ab","finish_reason":"error"}])),
        ] {
            assert!(parse(200, &raw).is_err());
        }
    }
    #[tokio::test(flavor = "current_thread")]
    async fn exact_multipart_for_files_and_screenshots_without_network() {
        use http_body_util::BodyExt;
        let pdf = PathBuf::from("target").join(format!(
            "dictapet-ocr-{}-{}.PDF",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&pdf, b"%PDF-1.7\n%%EOF").unwrap();
        for (source, extension) in [
            (Source::File(pdf.clone()), "pdf"),
            (Source::File("assets/idle.png".into()), "png"),
            (
                Source::Region(tiny_skia::Pixmap::new(8, 17).unwrap()),
                "png",
            ),
        ] {
            let mut req = request("test", source.into_part().unwrap())
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(req.url().as_str(), "https://api.deepseek.com/v1/tools/ocr");
            assert_eq!(req.method(), "POST");
            assert_eq!(req.headers()["authorization"], "Bearer test");
            let body = req
                .body_mut()
                .take()
                .unwrap()
                .collect()
                .await
                .unwrap()
                .to_bytes();
            let payload = String::from_utf8_lossy(&body);
            assert_eq!(payload.matches("Content-Disposition: form-data").count(), 2);
            assert!(payload.contains("name=\"purpose\"\r\n\r\ntext_recognition\r\n"));
            assert!(payload.contains(&format!("name=\"file\"; filename=\"document.{extension}\"")));
            assert!(!payload.contains("idle.png"));
            if extension == "pdf" {
                assert!(payload.contains("%PDF-1.7"));
                assert!(!payload.contains("dictapet-ocr-"));
            } else {
                assert!(body.windows(8).any(|w| w == b"\x89PNG\r\n\x1a\n"));
            }
        }
        std::fs::remove_file(pdf).unwrap();
    }
    #[test]
    fn size_and_filename_validation() {
        assert!(size_check(0).is_err());
        assert!(size_check(MAX_FILE).is_ok());
        assert!(size_check(MAX_FILE + 1).is_err());
        assert!(Source::File("Cargo.toml".into()).into_part().is_err());
        assert!(Source::File("assets/idle.png".into()).into_part().is_ok());
        assert!(
            Source::Region(tiny_skia::Pixmap::new(9, 11).unwrap())
                .into_part()
                .is_ok()
        );
    }
}
