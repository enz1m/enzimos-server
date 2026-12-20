use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(super) const CLOUD: &str = "https://api.netbird.io";

#[derive(Default)]
pub(super) struct Node {
    child: Option<Child>,
    online: bool,
    enrolling: bool,
    failed: bool,
    ports: Vec<u16>,
}

fn safe_login(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn profile_dir(svc: &Service, control: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    svc.dir
        .join(format!("netbird-{:x}", Sha256::digest(control.as_bytes())))
}

pub(super) fn remove_profile(svc: &Service, control: &str) -> Result<()> {
    match fs::remove_file(profile_dir(svc, control).join("profile.json")) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::internal(e)),
    }
}

impl Node {
    pub(super) async fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            child.kill().await.map_err(Error::internal)?;
        }
        *self = Self::default();
        Ok(())
    }

    pub(super) fn can_retry(&self) -> bool {
        self.failed
    }

    pub(super) async fn start(svc: &Service, control: &str, key: Option<&str>) -> Result<Self> {
        let dir = profile_dir(svc, control);
        crate::prepare_private_dir(&dir)?;
        let mut child = Command::new("/usr/lib/enzimos-server/enzimos-netbird")
            .current_dir(dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(Error::internal)?;
        let login = json!({"control":control,"key":key.unwrap_or_default(),"resume":key.is_none()});
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{login}\n").as_bytes())
            .await
            .map_err(Error::internal)?;
        Ok(Self {
            child: Some(child),
            enrolling: key.is_some(),
            ..Default::default()
        })
    }

    // Dropping an interrupted exchange must also withdraw its listeners.
    async fn exchange(&mut self, ports: Vec<u16>, stage: u16) -> Result<Value> {
        let mut child = self
            .child
            .take()
            .ok_or_else(|| Error::internal("NetBird unavailable"))?;
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(6), async {
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(format!("{}\n", json!({"ports":ports,"stage":stage})).as_bytes())
                .await?;
            BufReader::new(child.stdout.as_mut().unwrap())
                .read_line(&mut line)
                .await
        })
        .await
        .map_err(|_| Error::internal("NetBird timeout"))?
        .map_err(Error::internal)?;
        let mut reply: Value = serde_json::from_str(&line).map_err(Error::internal)?;
        if reply["login"].as_str().is_some_and(|s| !safe_login(s)) {
            return Err(Error::internal("Invalid NetBird login URL"));
        }
        if stage == 0 && reply["status"] == "Running" {
            self.ports = ports;
        } else if stage == 0 {
            self.ports.clear();
        }
        if reply["peers"].is_null() {
            reply["peers"] = json!([]);
        }
        self.child = Some(child);
        Ok(reply)
    }

    pub(super) async fn reconcile(
        &mut self,
        state: &AppState,
        svc: &Service,
        control: Option<&str>,
        ports: Vec<u16>,
    ) -> Value {
        let Some(control) = control else {
            *self = Self::default();
            return Value::Null;
        };
        if !self.enrolling
            && self.child.is_none()
            && let Ok(new) = Self::start(svc, control, None).await
        {
            self.child = new.child;
        }
        let mut result = self
            .exchange(ports, 0)
            .await
            .unwrap_or_else(|_| json!({"status":"Failed"}));
        self.failed = result["status"] == "Failed";
        if self.failed && !self.enrolling {
            self.child = None;
        }
        let online = result["status"] == "Running";
        if online {
            self.enrolling = false;
        }
        if self.online && !online {
            disconnected(state).await;
        }
        self.online = online;
        result["controlUrl"] = json!(control);
        result
    }

    pub(super) async fn stage(&mut self, port: u16) -> Result<bool> {
        let stage = if self.ports.contains(&port) { 0 } else { port };
        if self.exchange(self.ports.clone(), stage).await?["status"] != "Running" {
            return Err(Error::bad_request(
                "request-invalid",
                "Connect NetBird and check the app port.",
            ));
        }
        Ok(stage != 0)
    }

    pub(super) async fn finish(&mut self, port: u16, commit: bool) -> Result<()> {
        let mut child = self
            .child
            .take()
            .ok_or_else(|| Error::internal("NetBird unavailable"))?;
        let mut reply = String::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(format!("{commit}\n").as_bytes())
                .await?;
            BufReader::new(child.stdout.as_mut().unwrap())
                .read_line(&mut reply)
                .await
        })
        .await
        .map_err(|_| Error::internal("NetBird commit timeout"))?
        .map_err(Error::internal)?;
        if serde_json::from_str::<bool>(&reply).ok() != Some(commit) {
            return Err(Error::internal(
                "NetBird listener decision was not acknowledged",
            ));
        }
        if commit {
            self.ports.push(port);
        }
        self.child = Some(child);
        Ok(())
    }

    pub(super) async fn withdraw(&mut self, port: u16) {
        if self.ports.contains(&port) {
            let ports = self.ports.iter().copied().filter(|p| *p != port).collect();
            let _ = self.exchange(ports, 0).await;
        }
    }
}

pub(super) async fn disconnected(state: &AppState) {
    let _ = crate::dashboard::notify(
        state,
        NotificationLevel::Warning,
        "NetBird disconnected".into(),
        "Apps shared over NetBird are unreachable through this connection.".into(),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_one_management_origin_preserves_other_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Service::new(dir.path().join("acme"), false);
        for origin in [CLOUD, "https://other.example"] {
            let path = profile_dir(&svc, origin);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("profile.json"), "identity").unwrap();
        }
        remove_profile(&svc, CLOUD).unwrap();
        remove_profile(&svc, CLOUD).unwrap();
        assert!(!profile_dir(&svc, CLOUD).join("profile.json").exists());
        assert!(
            profile_dir(&svc, "https://other.example")
                .join("profile.json")
                .exists()
        );
    }

    #[tokio::test]
    async fn missing_commit_ack_restores_previous_grant() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Service::new(dir.path().join("acme"), false);
        let mut old = Policy::default();
        old.public.insert(
            "demo".into(),
            Grant {
                port: 9000,
                dataset: "data".into(),
                domain: "apps.example".into(),
            },
        );
        old.save(&svc).unwrap();
        let mut next = old.clone();
        let grant = next.public.remove("demo").unwrap();
        next.netbird.insert("demo".into(), grant);
        let child = Command::new("sh")
            .args([
                "-c",
                r#"read request
            echo '{"status":"Running"}'
            read decision"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut node = Node {
            child: Some(child),
            ..Default::default()
        };
        assert!(node.stage(9000).await.unwrap());
        assert!(
            save_exposure(&svc, &old, &next, &mut node, Some(9000))
                .await
                .is_err()
        );
        let restored = Policy::load(&svc).unwrap();
        assert!(restored.public.contains_key("demo") && restored.netbird.is_empty());
        assert!(node.child.is_none());
    }

    #[test]
    fn device_login_allows_external_identity_providers_only_over_https() {
        assert!(safe_login("https://id.example/device?code=123"));
        for url in [
            "http://id.example",
            "https://user@id.example",
            "javascript:void(0)",
        ] {
            assert!(!safe_login(url));
        }
    }

    #[tokio::test]
    async fn staged_port_waits_for_the_policy_decision() {
        for commit in [false, true] {
            let child = Command::new("sh")
                .args([
                    "-c",
                    r#"read request
                echo '{"status":"Running"}'
                read decision
                test "$decision" = "$1" && echo "$decision""#,
                    "listener",
                    &commit.to_string(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut node = Node {
                child: Some(child),
                ..Default::default()
            };
            assert!(node.stage(9000).await.unwrap());
            assert!(node.ports.is_empty());
            node.finish(9000, commit).await.unwrap();
            assert_eq!(node.ports.contains(&9000), commit);
            assert!(node.child.as_mut().unwrap().wait().await.unwrap().success());
        }
    }
}
