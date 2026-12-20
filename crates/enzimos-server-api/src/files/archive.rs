use super::*;
use axum::body::Bytes;
use std::io::{self, BufWriter, Read, Write};
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use zip::{ZipWriter, write::SimpleFileOptions};

// A slow download holds a blocking writer and the ZIP central directory.
static DOWNLOADS: Semaphore = Semaphore::const_new(4);

struct Sink(mpsc::Sender<io::Result<Bytes>>);
impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(data)))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Folder {
    state: AppState,
    account: String,
    uid: String,
    share: String,
    snapshot: Option<String>,
}

fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

// Escape the escape character too so different Linux names stay distinct.
fn zip_name(path: &str) -> String {
    let mut encoded = String::new();
    for c in path.chars() {
        if matches!(c, '%' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_ascii_control()
        {
            encoded.push_str(&format!("%{:02X}", c as u8));
        } else {
            encoded.push(c);
        }
    }
    encoded
}

impl Folder {
    fn params(&self, path: &str) -> Value {
        json!({"uid":self.uid, "share":self.share, "path":path, "snapshot":self.snapshot})
    }

    async fn page(&self, path: &str, cursor: Option<&str>) -> Result<Value> {
        let mut params = self.params(path);
        params["cursor"] = json!(cursor);
        files(&self.state, &self.account, "list", params).await
    }

    async fn response(self, path: String) -> Result<Response> {
        if !path.split('/').all(valid) {
            return Err(Error::bad_request("request-invalid", "Choose a folder"));
        }
        let name = zip_name(path.rsplit('/').next().unwrap_or_default());
        let permit = DOWNLOADS.try_acquire().map_err(|_| Error::too_many(5))?;
        let first = self.page(&path, None).await?;
        let (tx, rx) = mpsc::channel(4);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if self.write(&path, first, &tx).is_err() {
                let _ = tx.blocking_send(Err(io::Error::other("Folder download interrupted")));
            }
        });
        let mut response = Response::new(Body::from_stream(ReceiverStream::new(rx)));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            disposition("attachment", &format!("{name}.zip")),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Ok(response)
    }

    fn write(
        &self,
        root: &str,
        first: Value,
        tx: &mpsc::Sender<io::Result<Bytes>>,
    ) -> io::Result<()> {
        let runtime = tokio::runtime::Handle::current();
        let mut out = BufWriter::with_capacity(128 * 1024, Sink(tx.clone()));
        let mut zip = ZipWriter::new_stream(&mut out);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let prefix = root.rfind('/').map_or(0, |i| i + 1);
        let mut pending = vec![root.to_owned()];
        let mut first = Some(first);
        while let Some(folder) = pending.pop() {
            zip.add_directory(zip_name(&folder[prefix..]), options)?;
            let mut cursor = None;
            loop {
                if tx.is_closed() {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                let page = match first.take() {
                    Some(page) => page,
                    None => runtime
                        .block_on(self.page(&folder, cursor.as_deref()))
                        .map_err(|e| io::Error::other(e.code))?,
                };
                for item in page["entries"]
                    .as_array()
                    .ok_or(io::ErrorKind::InvalidData)?
                {
                    let name = item["name"]
                        .as_str()
                        .filter(|n| valid(n))
                        .ok_or(io::ErrorKind::InvalidData)?;
                    let path = format!("{folder}/{name}");
                    match item["kind"].as_str() {
                        Some("folder") => pending.push(path),
                        Some("file") => {
                            let (fd, info) = runtime
                                .block_on(self.state.system.open_file(
                                    &self.account,
                                    "read",
                                    self.params(&path),
                                ))
                                .map_err(|e| io::Error::other(e.code))?;
                            let size = info["size"].as_u64().ok_or(io::ErrorKind::InvalidData)?;
                            let mut opts = options.large_file(size >= u32::MAX as u64);
                            if let Some(time) = info["modified"].as_i64().and_then(|stamp| {
                                time::OffsetDateTime::from_unix_timestamp(stamp).ok()
                            }) && let Ok(date) = zip::DateTime::from_date_and_time(
                                time.year() as u16,
                                time.month() as u8,
                                time.day(),
                                time.hour(),
                                time.minute(),
                                time.second(),
                            ) {
                                opts = opts.last_modified_time(date);
                            }
                            zip.start_file(zip_name(&path[prefix..]), opts)?;
                            let mut file = std::fs::File::from(fd).take(size);
                            if io::copy(&mut file, &mut zip)? != size {
                                return Err(io::ErrorKind::UnexpectedEof.into());
                            }
                        }
                        Some("other") => continue,
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                }
                cursor = page["next"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
        }
        zip.finish()?;
        out.flush()
    }
}

pub(super) async fn download(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
) -> Result<Response> {
    Folder {
        state,
        account: me.account.name,
        uid: me.account.uid128,
        share,
        snapshot: at.snapshot,
    }
    .response(at.path)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{OpenedFuture, QueryFuture, SystemClient};
    use std::{io::Cursor, sync::Arc};

    struct Library;
    impl SystemClient for Library {
        fn call(&self, call: Call) -> QueryFuture<'_> {
            Box::pin(async move {
                let Call::Files {
                    account,
                    action,
                    params,
                } = call
                else {
                    panic!()
                };
                assert_eq!(action, "list");
                assert_eq!(account, "reader");
                assert_eq!(params["uid"], "uid");
                assert_eq!(params["share"], "photos");
                assert_eq!(params["snapshot"], "before");
                match (params["path"].as_str().unwrap(), params["cursor"].as_str()) {
                    ("home/trip", None) => {
                        Ok(json!({"entries":[{"kind":"folder","name":"empty"}],"next":"dempty"}))
                    }
                    ("home/trip", Some("dempty")) => {
                        Ok(json!({"entries":[{"kind":"file","name":"été.txt"}]}))
                    }
                    ("home/trip/empty", None) => Ok(json!({"entries":[]})),
                    ("a:b", None) => Ok(json!({"entries":[
                        {"kind":"other","name":"link"},
                        {"kind":"file","name":"x:y"},
                        {"kind":"file","name":"x%3Ay"},
                        {"kind":"file","name":"..\\escape"},
                        {"kind":"other","name":"pipe"}
                    ]})),
                    ("unsafe", None) => Ok(json!({"entries":[{"kind":"file","name":"../escape"}]})),
                    ("changed", None) => Ok(json!({"entries":[{"kind":"file","name":"missing"}]})),
                    _ => Err(Error::forbidden("no access")),
                }
            })
        }
        fn open_file<'a>(
            &'a self,
            account: &'a str,
            mode: &'a str,
            params: Value,
        ) -> OpenedFuture<'a> {
            Box::pin(async move {
                assert_eq!((account, mode), ("reader", "read"));
                assert_eq!(params["uid"], "uid");
                assert_eq!(params["share"], "photos");
                assert_eq!(params["snapshot"], "before");
                if params["path"] == "changed/missing" {
                    return Err(Error::forbidden("access revoked"));
                }
                assert!(matches!(
                    params["path"].as_str(),
                    Some("home/trip/été.txt" | "a:b/x:y" | "a:b/x%3Ay" | "a:b/..\\escape")
                ));
                let mut file = tempfile::tempfile().unwrap();
                file.write_all(b"holiday").unwrap();
                std::io::Seek::rewind(&mut file).unwrap();
                Ok((file.into(), json!({"size":7})))
            })
        }
    }

    fn folder() -> Folder {
        Folder {
            state: AppState::for_tests(None).0.with_system(Arc::new(Library)),
            account: "reader".into(),
            uid: "uid".into(),
            share: "photos".into(),
            snapshot: Some("before".into()),
        }
    }

    #[tokio::test]
    async fn archive_keeps_snapshot_scope_across_pages_and_preserves_empty_folders() {
        let response = folder().response("home/trip".into()).await.unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
        assert!(
            response.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .contains("trip.zip")
        );
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 3);
        assert!(zip.by_name("trip/empty/").unwrap().is_dir());
        let mut text = String::new();
        zip.by_name("trip/été.txt")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "holiday");
    }

    #[tokio::test]
    async fn linux_names_stay_distinct_and_special_entries_are_skipped() {
        let response = folder().response("a:b".into()).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(
            zip.file_names()
                .map(|name| name.unwrap())
                .collect::<Vec<_>>(),
            [
                "a%3Ab/",
                "a%3Ab/x%3Ay",
                "a%3Ab/x%253Ay",
                "a%3Ab/..%5Cescape"
            ]
        );
    }

    #[tokio::test]
    async fn access_loss_and_unsafe_names_fail_the_download() {
        assert_eq!(
            folder()
                .response("private".into())
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );
        for path in ["unsafe", "changed"] {
            let response = folder().response(path.into()).await.unwrap();
            assert!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .is_err()
            );
        }
    }
}
