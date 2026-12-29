//! Connecting bodies over stdio, sockets and in-process streams, and their read loops.
use super::*;

impl BodyRouter {
    /// Connects a child process speaking Waist-2 NDJSON over `stdin`/`stdout` with extra
    /// injected environment variables (e.g. `MONOHARNESS_PLUGIN_CONFIG`), runs `body/discover`
    /// under `hook_timeout_ms`, and registers it into routing and Core.
    pub async fn connect_stdio_process_with_env(
        &self,
        command: &str,
        args: &[String],
        extra_envs: &[(String, String)],
    ) -> Result<BodyId, BodyRpcError> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(extra_envs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| BodyRpcError::Transport(format!("failed to spawn '{command}': {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| BodyRpcError::Transport("child missing piped stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BodyRpcError::Transport("child missing piped stdout".to_owned()))?;
        self.inner
            .lock_unpoisoned("router lock")
            .children
            .push(child);
        self.connect_ndjson_stream(stdout, stdin, None).await
    }

    /// Connects any bidirectional async NDJSON stream (`AsyncRead` + `AsyncWrite`), runs
    /// `body/discover` under `hook_timeout_ms`, registers places/capabilities, and submits
    /// `Input::BodyState` to Core.
    pub async fn connect_ndjson_stream<R, W>(
        &self,
        reader: R,
        writer: W,
        expected_body_id: Option<BodyId>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        self.connect_ndjson_stream_for_soul(reader, writer, expected_body_id, None, None)
            .await
    }

    /// Connects a bidirectional NDJSON stream and binds it to `soul_id` when specified. `plugin_id`
    /// is known from the start, because messages can come before this returns.
    pub async fn connect_ndjson_stream_for_soul<R, W>(
        &self,
        reader: R,
        writer: W,
        expected_body_id: Option<BodyId>,
        soul_id: Option<String>,
        plugin_id: Option<&str>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbound_tx, outbound_rx) = mpsc::channel::<String>(DEFAULT_BOUNDED_QUEUE_CAP);
        let (close_writer, close_rx) = tokio::sync::watch::channel(false);
        let pending_rpcs: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let next_rpc_id = Arc::new(AtomicI64::new(1));

        spawn_ndjson_writer(writer, outbound_rx, Arc::clone(&alive), close_rx);

        let body_slot: Arc<Mutex<Option<BodyId>>> = Arc::new(Mutex::new(expected_body_id.clone()));

        // Spawn reader task for NDJSON lines (responses + inbound body requests).
        let router_r = self.clone();
        let pending_r = Arc::clone(&pending_rpcs);
        let outbound_r = outbound_tx.clone();
        let alive_r = Arc::clone(&alive);
        let body_slot_r = Arc::clone(&body_slot);
        tokio::spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buf_reader.read_line(&mut line).await {
                    Ok(0) => {
                        // EOF -> body exited or crashed.
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let current_body_id = body_slot_r.lock_unpoisoned("body_slot lock").clone();
                        router_r
                            .handle_inbound_ndjson_line(
                                trimmed,
                                current_body_id.as_ref(),
                                &pending_r,
                                &outbound_r,
                            )
                            .await;
                    }
                    Err(err) => {
                        let bid = body_slot_r.lock_unpoisoned("body_slot lock").clone();
                        router_r.diagnostics.log(
                            router_r.clock.now(),
                            LogLevel::Warn,
                            "gateway.body",
                            &format!(
                                "body {} read error: {err}",
                                bid.as_ref().map_or("<unknown>", BodyId::as_str)
                            ),
                        );
                        break;
                    }
                }
            }

            alive_r.store(false, Ordering::SeqCst);
            drop_pending_rpcs(&pending_r);
            let disconnected_bid = body_slot_r.lock_unpoisoned("body_slot lock").clone();
            if let Some(bid) = disconnected_bid {
                router_r
                    .handle_body_disconnect_async(&bid, "body stream closed unexpectedly")
                    .await;
            }
        });

        let probe_conn = BodyConnection {
            body_id: expected_body_id
                .clone()
                .unwrap_or_else(|| BodyId::new("discovering")),
            run_nonce: self.run_nonce,
            places: Vec::new(),
            capabilities: Vec::new(),
            concurrent: false,
            resources: BTreeMap::new(),
            outbound_tx: outbound_tx.clone(),
            close_writer: close_writer.clone(),
            pending_rpcs: Arc::clone(&pending_rpcs),
            next_rpc_id: Arc::clone(&next_rpc_id),
            alive: Arc::clone(&alive),
        };

        let discover_val: Value = probe_conn
            .call(
                Waist2Method::BodyDiscover,
                BodyDiscoverParams {
                    headers: Waist2Headers::new("discover"),
                    body_id: expected_body_id.clone(),
                },
                self.hook_timeout_ms,
                self.clock.as_ref(),
            )
            .await?;
        let discover: BodyDiscoverResult = serde_json::from_value(discover_val.clone())
            .map_err(|e| BodyRpcError::Serialization(e.to_string()))?;

        if let Err(ver_err) = check_version(discover.protocol_version, CURRENT_PROTOCOL_VERSION) {
            alive.store(false, Ordering::SeqCst);
            return Err(BodyRpcError::Protocol(Waist2Error::unsupported_version(
                ver_err.received,
                ver_err.supported,
            )));
        }

        let mut caps = discover.capabilities;
        sort_capabilities(&mut caps);
        // Per-soul plugin instances register under the supervisor-supplied
        // expected id ("{plugin}@{soul}") so the same plugin binary serving
        // several souls never collides on the child's declared body id.
        let body_id = expected_body_id
            .clone()
            .unwrap_or_else(|| discover.body_id.clone());
        *body_slot.lock_unpoisoned("body_slot lock") = Some(body_id.clone());

        if let Some(cmds_val) = discover_val.get("_meta").and_then(|m| m.get("commands")) {
            match serde_json::from_value::<Vec<CommandSpec>>(cmds_val.clone()) {
                Ok(cmds) => {
                    self.commands
                        .lock_unpoisoned("commands lock")
                        .register_plugin_commands(&body_id, cmds);
                }
                Err(err) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.commands",
                        &format!("failed to parse _meta.commands for body '{body_id}': {err}"),
                    );
                }
            }
        }

        let declared_display_name = discover_val
            .get("_meta")
            .and_then(|m| m.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let declared_cap_labels: BTreeMap<String, String> = discover_val
            .get("_meta")
            .and_then(|m| m.get("capability_labels"))
            .and_then(Value::as_object)
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        let label = v.as_str()?.trim();
                        if k.trim().is_empty() || label.is_empty() {
                            None
                        } else {
                            Some((k.trim().to_owned(), label.to_owned()))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let declared_visual_meta: Option<crate::plugins::PluginVisualMetadata> = discover_val
            .get("_meta")
            .and_then(|meta| {
                serde_json::from_value::<crate::plugins::PluginVisualMetadata>(meta.clone()).ok()
            })
            .map(|mut visual| {
                if let Some(svg) = visual.icon_svg.take() {
                    let trimmed = svg.trim().to_owned();
                    if crate::plugins::validate_icon_svg(&trimmed).is_ok() {
                        visual.icon_svg = Some(trimmed);
                    }
                }
                visual.config_schema.retain(|f| !f.key.trim().is_empty());
                visual
            });

        let conn = BodyConnection {
            body_id: body_id.clone(),
            run_nonce: self.run_nonce,
            places: discover.places.clone(),
            capabilities: caps.clone(),
            concurrent: discover_val["_meta"]["concurrent"] == true,
            resources: BTreeMap::new(),
            outbound_tx,
            close_writer,
            pending_rpcs,
            next_rpc_id,
            alive: Arc::clone(&alive),
        };

        {
            let mut st = self.inner.lock_unpoisoned("router lock");
            if expected_body_id.is_some() && st.bodies.contains_key(&body_id) {
                alive.store(false, Ordering::SeqCst);
                return Err(BodyRpcError::Transport(format!(
                    "body '{}' already connected",
                    body_id.as_str()
                )));
            }
            if let Some(soul) = soul_id.or_else(|| soul_binding_of(&body_id)) {
                st.body_soul.insert(body_id.clone(), soul);
            }
            if let Some(plugin) = plugin_id {
                st.body_plugins.insert(body_id.clone(), plugin.to_owned());
            }
            register_body_places(&mut st, &body_id, &discover.places);
            if let Some(name) = declared_display_name {
                st.body_display_names.insert(body_id.clone(), name);
            } else {
                st.body_display_names.remove(&body_id);
            }
            if declared_cap_labels.is_empty() {
                st.body_capability_labels.remove(&body_id);
            } else {
                st.body_capability_labels
                    .insert(body_id.clone(), declared_cap_labels);
            }
            if let Some(visual) = declared_visual_meta
                && !visual.is_empty()
            {
                st.body_visual_metadata.insert(body_id.clone(), visual);
            } else {
                st.body_visual_metadata.remove(&body_id);
            }
            st.bodies.insert(body_id.clone(), conn);
        }

        if let Some(service) = &self.seams.pre_queue_service {
            service.index_capabilities(&body_id, &caps);
        }

        let body_state = BodyState {
            protocol_version: discover.protocol_version,
            body_id: body_id.clone(),
            status: BodyStatus::Ready,
            capabilities: caps,
            timestamp_ms: self.clock.now(),
        };
        self.submit_reliable(
            Input::BodyState(body_state),
            "gateway.body",
            &format!("failed to submit BodyState Ready for '{body_id}'"),
        )
        .await;

        Ok(body_id)
    }

    /// Synchronously registers an in-process NDJSON Waist-2 body (e.g. `builtin-concierge`)
    /// whose [`BodyDiscoverResult`] is already known, spawning its async NDJSON reader/writer
    /// loops and enqueuing `Input::BodyState(Ready)` immediately so no race window exists
    /// between `GatewayOwner::new` and the first `read_events` / `capabilities_list` / turn.
    pub(crate) fn register_inprocess_ndjson_body<R, W>(
        &self,
        reader: R,
        writer: W,
        discover: BodyDiscoverResult,
        declared_display_name: Option<String>,
    ) -> BodyId
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbound_tx, outbound_rx) = mpsc::channel::<String>(DEFAULT_BOUNDED_QUEUE_CAP);
        let (close_writer, close_rx) = tokio::sync::watch::channel(false);
        let pending_rpcs: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let next_rpc_id = Arc::new(AtomicI64::new(1));

        spawn_ndjson_writer(writer, outbound_rx, Arc::clone(&alive), close_rx);

        let mut caps = discover.capabilities;
        sort_capabilities(&mut caps);
        let body_id = discover.body_id;

        let router_r = self.clone();
        let pending_r = Arc::clone(&pending_rpcs);
        let outbound_r = outbound_tx.clone();
        let alive_r = Arc::clone(&alive);
        let bid_r = body_id.clone();
        tokio::spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buf_reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        router_r
                            .handle_inbound_ndjson_line(
                                trimmed,
                                Some(&bid_r),
                                &pending_r,
                                &outbound_r,
                            )
                            .await;
                    }
                    Err(err) => {
                        router_r.diagnostics.log(
                            router_r.clock.now(),
                            LogLevel::Warn,
                            "gateway.body",
                            &format!("body {} read error: {err}", bid_r.as_str()),
                        );
                        break;
                    }
                }
            }

            alive_r.store(false, Ordering::SeqCst);
            drop_pending_rpcs(&pending_r);
            router_r
                .handle_body_disconnect_async(&bid_r, "in-process body stream closed")
                .await;
        });

        let conn = BodyConnection {
            body_id: body_id.clone(),
            run_nonce: self.run_nonce,
            places: discover.places.clone(),
            capabilities: caps.clone(),
            concurrent: false,
            resources: BTreeMap::new(),
            outbound_tx,
            close_writer,
            pending_rpcs,
            next_rpc_id,
            alive,
        };

        {
            let mut st = self.inner.lock_unpoisoned("router lock");
            register_body_places(&mut st, &body_id, &discover.places);
            if let Some(name) = declared_display_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                st.body_display_names.insert(body_id.clone(), name);
            } else {
                st.body_display_names.remove(&body_id);
            }
            st.bodies.insert(body_id.clone(), conn);
        }

        if let Some(service) = &self.seams.pre_queue_service {
            service.index_capabilities(&body_id, &caps);
        }

        let body_state = BodyState {
            protocol_version: discover.protocol_version,
            body_id: body_id.clone(),
            status: BodyStatus::Ready,
            capabilities: caps,
            timestamp_ms: self.clock.now(),
        };
        if self
            .ingress
            .try_submit(Input::BodyState(body_state.clone()))
            .is_err()
        {
            let router_s = self.clone();
            let bid_s = body_id.clone();
            tokio::spawn(async move {
                router_s
                    .submit_reliable(
                        Input::BodyState(body_state),
                        "gateway.body",
                        &format!("failed to submit BodyState Ready for '{bid_s}'"),
                    )
                    .await;
            });
        }

        body_id
    }
}

/// Lets go of every RPC still waiting on a body whose stream closed. The caller learns that the
/// connection is gone, not that the body refused: whether it did the work is unknown.
fn drop_pending_rpcs(pending: &PendingRpcMap) {
    pending.lock_unpoisoned("pending_rpcs lock").clear();
}

/// Writes each outbound line to the body, newline-terminated; a write failure marks the
/// connection dead.
pub(super) fn spawn_ndjson_writer<W>(
    mut writer: W,
    mut outbound_rx: mpsc::Receiver<String>,
    alive: Arc<AtomicBool>,
    mut close_rx: tokio::sync::watch::Receiver<bool>,
) where
    W: AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        if *close_rx.borrow() {
            return;
        }
        loop {
            tokio::select! {
                biased;
                changed = close_rx.changed() => {
                    if changed.is_err() || *close_rx.borrow() {
                        break;
                    }
                }
                maybe_line = outbound_rx.recv() => {
                    let Some(line) = maybe_line else {
                        break;
                    };
                    if writer.write_all(line.as_bytes()).await.is_err()
                        || writer.write_all(b"\n").await.is_err()
                        || writer.flush().await.is_err()
                    {
                        alive.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
    });
}
