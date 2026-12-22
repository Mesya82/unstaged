use super::*;
pub(super) struct Document {
    pub(super) uri: Url,
    path: String,
    text: String,
    pub(super) version: i32,
    revision: Option<FileRevision>,
}

pub struct Session {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    incoming: Receiver<Value>,
    next_id: u64,
    pub(super) document: Option<Document>,
    project: Project,
    root_uri: Url,
    definition_wait_until: Instant,
}

fn retry_definition(
    reply: &Value,
    next: Instant,
    startup_deadline: Instant,
    modified_deadline: &mut Option<Instant>,
) -> bool {
    let starting = next <= startup_deadline;
    match reply.pointer("/error/code").and_then(Value::as_i64) {
        // A slow ContentModified reply can itself take longer than the retry window.
        Some(-32801) => {
            let deadline = modified_deadline.get_or_insert_with(|| next + Duration::from_secs(2));
            starting || next <= *deadline
        }
        Some(-32800 | -32802) => starting,
        Some(_) => false,
        None => {
            starting
                && reply.get("result").is_some_and(|result| {
                    result.is_null() || result.as_array().is_some_and(Vec::is_empty)
                })
        }
    }
}

impl Session {
    #[cfg(test)]
    pub fn start(repo: &Repository, project: &Project) -> Result<Self> {
        Self::start_with_spawn(repo, project, Command::spawn)
    }

    pub(crate) fn start_with_spawn(
        repo: &Repository,
        project: &Project,
        spawn: impl FnOnce(&mut Command) -> std::io::Result<Child>,
    ) -> Result<Self> {
        let root_uri = file_uri(repo, &project.root)?;
        let mut command = project.profile.command(repo, &project.root)?;
        command.stdin(Stdio::piped()).stderr(Stdio::null());
        let mut child = spawn(&mut command).map_err(|error| {
            format!(
                "Could not start the {} language server. {error}",
                project.profile.name
            )
        })?;
        let stdin = child.stdin.take().expect("piped language server stdin");
        let stdout = child.stdout.take().expect("piped language server stdout");
        let (sender, incoming) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let mut input = BufReader::new(stdout);
            while let Ok(message) = read_message(&mut input) {
                if message.get("id").is_some() && sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut session = Self {
            child: Some(child),
            stdin: Some(stdin),
            incoming,
            next_id: 0,
            document: None,
            project: project.clone(),
            root_uri,
            definition_wait_until: Instant::now(),
        };
        let response = session.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": session.root_uri.as_str(),
                "workspaceFolders": session.workspace_folders(),
                "initializationOptions": project.profile.initialization_options,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] },
                    "workspace": { "configuration": true, "workspaceFolders": true },
                    "textDocument": { "definition": { "linkSupport": true } },
                },
            }),
        )?;
        let response = session.response_result(response)?;
        if response
            .pointer("/capabilities/positionEncoding")
            .and_then(Value::as_str)
            .is_some_and(|encoding| encoding != "utf-16")
        {
            return Err("The language server selected an unsupported position encoding.".into());
        }
        session.notify("initialized", json!({}))?;
        if !project.profile.settings.is_null() {
            session.notify(
                "workspace/didChangeConfiguration",
                json!({"settings": project.profile.settings}),
            )?;
        }
        session.definition_wait_until =
            Instant::now() + Duration::from_millis(project.profile.retry_empty_definition_ms);
        Ok(session)
    }

    pub fn key(&self) -> (&str, &Path) {
        self.project.key()
    }

    pub fn sync_document(&mut self, repo: &Repository, path: &str, text: &str) -> Result<()> {
        let relative = Path::new(path);
        if !is_relative_file(relative) || (repo.distro.is_some() && path.contains('\\')) {
            return Err("The language document is outside the worktree.".into());
        }
        let uri = file_uri(repo, &repo.directory.join(relative))?;
        if let Some(document) = &self.document {
            if document.uri == uri {
                if document.text == text {
                    return Ok(());
                }
                let version = document
                    .version
                    .checked_add(1)
                    .ok_or("Language document version exhausted.")?;
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri.as_str(), "version": version },
                        "contentChanges": [{ "text": text }],
                    }),
                )?;
                let document = self.document.as_mut().expect("open language document");
                document.text.clear();
                document.text.push_str(text);
                document.version = version;
                document.revision = None;
                return Ok(());
            }
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": document.uri.as_str() } }),
            )?;
            self.document = None;
        }
        let language = &self
            .project
            .profile
            .file_rule(path)
            .ok_or("No language profile handles this file.")?
            .language_id;
        self.notify("textDocument/didOpen", json!({
            "textDocument": { "uri": uri.as_str(), "text": text, "languageId": language, "version": 1 },
        }))?;
        self.document = Some(Document {
            uri,
            path: path.into(),
            text: text.to_owned(),
            version: 1,
            revision: None,
        });
        Ok(())
    }

    pub fn worktree_document(
        &mut self,
        repo: &Repository,
        path: &str,
        revision: &FileRevision,
    ) -> Result<&str> {
        let relative = Path::new(path);
        if repo.source_revision(relative)?.as_ref() != Some(revision) {
            return Err(crate::repository::OUTDATED.into());
        }
        let synchronized = self.document.as_ref().is_some_and(|document| {
            document.path == path && document.revision.as_ref() == Some(revision)
        });
        if !synchronized {
            let text = repo.read_source(relative)?;
            if repo.source_revision(relative)?.as_ref() != Some(revision) {
                return Err(crate::repository::OUTDATED.into());
            }
            self.sync_document(repo, path, &text)?;
            self.document
                .as_mut()
                .expect("open language document")
                .revision = Some(revision.clone());
        }
        Ok(&self.document.as_ref().expect("open language document").text)
    }

    pub fn definition(&mut self, repo: &Repository, position: Value) -> Result<Option<Definition>> {
        let uri = &self.document.as_ref().expect("open language document").uri;
        let params = json!({
            "textDocument": { "uri": uri.as_str() },
            "position": position,
        });
        let now = Instant::now();
        let startup_deadline = std::mem::replace(&mut self.definition_wait_until, now);
        let mut modified_deadline = None;
        let interval = Duration::from_millis(300);
        let result = loop {
            let reply = self.request("textDocument/definition", params.clone())?;
            let next = Instant::now() + interval;
            if !retry_definition(&reply, next, startup_deadline, &mut modified_deadline) {
                break self.response_result(reply)?;
            }
            std::thread::sleep(interval);
        };
        // shortcut: show the first definition, add a target picker for ambiguous results.
        let location = if let Some(values) = result.as_array() {
            values.first().unwrap_or(&Value::Null)
        } else {
            &result
        };
        let Some(target) = location
            .get("targetUri")
            .or_else(|| location.get("uri"))
            .and_then(Value::as_str)
        else {
            return Ok(None);
        };
        let line = location
            .pointer("/targetSelectionRange/start/line")
            .or_else(|| location.pointer("/range/start/line"))
            .and_then(Value::as_u64)
            .and_then(|line| usize::try_from(line).ok())
            .and_then(|line| line.checked_add(1))
            .ok_or("The server returned an invalid definition line.")?;
        let path = target_path(repo, target)?;
        Ok(Some(Definition { path, line }))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let reply = self
                .incoming
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|error| {
                    format!(
                        "The {} language server did not respond. {error}",
                        self.project.profile.name
                    )
                })?;
            if let Some(method) = reply.get("method").and_then(Value::as_str) {
                let id = &reply["id"];
                let response = match method {
                    "workspace/configuration" => {
                        let items = reply
                            .pointer("/params/items")
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        let settings: Vec<_> = items
                            .iter()
                            .map(|item| {
                                self.configuration(item.get("section").and_then(Value::as_str))
                            })
                            .collect();
                        json!({ "result": settings })
                    }
                    "workspace/workspaceFolders" => json!({ "result": self.workspace_folders() }),
                    "client/registerCapability" | "window/workDoneProgress/create" => {
                        json!({ "result": null })
                    }
                    _ => json!({ "error": { "code": -32601, "message": "Method not supported" } }),
                };
                let mut response = response;
                response["jsonrpc"] = json!("2.0");
                response["id"] = id.clone();
                self.send(response)?;
            } else if reply["id"].as_u64() == Some(id) {
                return Ok(reply);
            }
        }
    }

    fn response_result(&self, mut reply: Value) -> Result<Value> {
        if let Some(error) = reply.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Unknown error.");
            let code = error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            return Err(format!(
                "The {} language server reported an error ({code}). {message}",
                self.project.profile.name
            ));
        }
        Ok(reply
            .get_mut("result")
            .map(Value::take)
            .unwrap_or(Value::Null))
    }

    fn workspace_folders(&self) -> Value {
        let name = self
            .project
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("worktree");
        json!([{ "uri": self.root_uri.as_str(), "name": name }])
    }

    fn configuration(&self, section: Option<&str>) -> &Value {
        let settings = &self.project.profile.settings;
        match section.filter(|section| !section.is_empty()) {
            None => settings,
            Some(section) => settings
                .get(section)
                .or_else(|| {
                    section
                        .split('.')
                        .try_fold(settings, |value, key| value.get(key))
                })
                .unwrap_or(&Value::Null),
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    fn send(&mut self, message: Value) -> Result<()> {
        let content = serde_json::to_string(&message).map_err(|error| error.to_string())?;
        let stdin = self.stdin.as_mut().expect("running language server stdin");
        write!(stdin, "Content-Length: {}\r\n\r\n{content}", content.len())
            .and_then(|_| stdin.flush())
            .map_err(|error| {
                format!(
                    "Could not send to the {} language server. {error}",
                    self.project.profile.name
                )
            })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(1);
                while Instant::now() < deadline {
                    if child.try_wait().ok().flatten().is_some() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

fn read_message(input: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    let mut header_budget = 8192;
    loop {
        let mut line = Vec::new();
        let count = input
            .by_ref()
            .take(header_budget)
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        if count == 0 || !line.ends_with(b"\n") {
            return Err("Invalid or closed language server stream.".into());
        }
        header_budget -= count as u64;
        if matches!(line.as_slice(), b"\r\n" | b"\n") {
            break;
        }
        let line = std::str::from_utf8(&line).map_err(|error| error.to_string())?;
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length
        .filter(|length| *length <= MESSAGE_LIMIT)
        .ok_or("Invalid language server message length.")?;
    let mut payload = vec![0; length];
    input
        .read_exact(&mut payload)
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&payload).map_err(|error| error.to_string())
}

#[test]
fn retries_content_modified_after_startup_within_a_bound() {
    let modified = json!({"error": {"code": -32801}});
    let startup = Instant::now();
    let late = startup + Duration::from_secs(10);
    let mut deadline = None;
    assert!(retry_definition(&modified, late, startup, &mut deadline));
    assert!(!retry_definition(
        &modified,
        late + Duration::from_secs(3),
        startup,
        &mut deadline
    ));
    assert!(!retry_definition(
        &json!({"result": null}),
        late,
        startup,
        &mut deadline
    ));
    assert!(!retry_definition(
        &json!({"error": {"code": -32602}}),
        startup,
        startup,
        &mut deadline
    ));
}
