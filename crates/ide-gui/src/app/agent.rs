//! Agent turn lifecycle: in-process and daemon turns, approvals, retries, stopping, and polling agent/MCP events back into the UI.

use super::composer::compose_user_message;
use super::*;

impl RushApp {
    pub(super) fn send(&mut self) {
        let typed = self.input.trim().to_string();
        if typed.is_empty() && self.attachments.is_empty() {
            return;
        }
        if self.provider_id.is_empty() {
            self.report_error("no provider configured");
            return;
        }
        self.model_menu_open = false;
        // Fold text attachments into the text; images become content blocks.
        let text = compose_user_message(&typed, &self.attachments);
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(ContentBlock::Text { text });
        }
        for attachment in &self.attachments {
            if let Some(image) = &attachment.image {
                content.push(ContentBlock::Image {
                    media_type: image.media_type.clone(),
                    data: image.data.clone(),
                });
            }
        }
        self.attachments.clear();
        self.preview = None;
        // Busy but listening: queue the message for after the current turn.
        if self.busy {
            self.queued.push(Message {
                role: Role::User,
                content,
                meta: None,
            });
            self.input.clear();
            self.status = format!("queued · {} waiting", self.queued.len());
            return;
        }
        self.start_turn(content);
    }

    /// The agent's input-token budget: the project/global cap (0 = auto) clamped
    /// to the active model's context window minus a reply reserve.
    pub(super) fn input_budget(&self) -> u64 {
        let configured = self
            .project_settings
            .effective_input_budget(self.core.config().ui.input_budget_tokens);
        self.core
            .config()
            .usable_input_tokens(&self.provider_id, &self.model, configured)
    }

    /// Context-folding policy from Settings → General.
    pub(super) fn fold_config(&self) -> ide_agent::FoldConfig {
        let prefs = &self.core.config().ui;
        ide_agent::FoldConfig {
            enabled: prefs.fold_context,
            trigger_pct: prefs.fold_trigger_pct as u64,
            target_pct: prefs.fold_target_pct as u64,
            keep_recent_groups: prefs.keep_recent_groups as usize,
        }
    }

    /// The same policy in wire form, for `rushd`.
    pub(super) fn fold_params(&self) -> ide_server::proto::FoldParams {
        let prefs = &self.core.config().ui;
        ide_server::proto::FoldParams {
            enabled: prefs.fold_context,
            trigger_pct: prefs.fold_trigger_pct as u64,
            target_pct: prefs.fold_target_pct as u64,
            keep_recent_groups: prefs.keep_recent_groups as usize,
        }
    }

    /// Re-run the last turn after an error. The history already ends with the
    /// failed user message, so pop it and hand it back to `start_turn`.
    pub(super) fn retry_turn(&mut self) {
        if self.busy {
            return;
        }
        let Some(last) = self.chat.last() else {
            return;
        };
        if last.role != Role::User {
            return;
        }
        let content = last.content.clone();
        self.chat.pop();
        self.retry_available = false;
        self.retrying = None;
        self.start_turn(content);
    }

    pub(super) fn start_turn(&mut self, content: Vec<ContentBlock>) {
        if self.daemon {
            self.start_turn_daemon(content);
            return;
        }
        let root = self.active_project_path();
        let Some(agent) = self.core.agent(&self.provider_id, self.model.clone(), root) else {
            self.report_error(format!("unknown provider `{}`", self.provider_id));
            return;
        };

        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;

        let agent = agent.with_cancel(self.cancel.clone());
        let agent = agent.with_max_tokens(self.effort.max_tokens());
        let agent = agent.with_ledger(self.change_ledger.clone());
        let agent = agent.with_folding(self.fold_config());
        let agent = agent.with_input_budget(self.input_budget());
        let agent = match self.mode {
            AgentMode::Auto => agent.with_mode(PermissionMode::Auto),
            AgentMode::Ask => {
                let (gate, rx) = approval_channel();
                self.approval_rx = Some(rx);
                agent.with_mode(PermissionMode::Ask).with_approvals(gate)
            }
            AgentMode::Plan => agent.with_mode(PermissionMode::Plan),
        };

        self.chat.push(Message {
            role: Role::User,
            content,
            meta: None,
        });
        self.retry_available = false;
        self.retrying = None;
        self.input.clear();
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = format!("running · {} mode", self.mode.label());

        let history = self.chat.clone();
        let (tx, rx) = std::sync::mpsc::channel::<UiMsg>();
        let ui_tx: Sender<UiMsg> = tx;

        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = ui_tx.send(UiMsg::Done(Err(err.to_string())));
                    return;
                }
            };

            runtime.block_on(async move {
                let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
                let forward_tx = ui_tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = event_rx.recv().await {
                        if forward_tx.send(UiMsg::Event(event)).is_err() {
                            break;
                        }
                    }
                });

                let result = agent.run(history, Some(event_tx)).await;
                let _ = forward.await;
                let _ = ui_tx.send(UiMsg::Done(result.map_err(|e| e.to_string())));
            });
        });

        self.rx = Some(rx);
    }

    /// Run a turn in the `rushd` daemon (over the named pipe) and forward its
    /// events to the same `UiMsg` channel the in-process path uses. Enabled by
    /// `RUSH_DAEMON`. Ask-mode approvals round-trip: the daemon surfaces a
    /// pending prompt in `agent_poll`, this thread forwards it to the UI, and the
    /// user's decision goes back as `agent_approve`.
    pub(super) fn start_turn_daemon(&mut self, content: Vec<ContentBlock>) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.daemon_approval_tx = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;

        self.chat.push(Message {
            role: Role::User,
            content,
            meta: None,
        });
        self.retry_available = false;
        self.retrying = None;
        self.input.clear();
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = format!("running · {} mode · daemon", self.mode.label());

        let history = self.chat.clone();
        let (project, session) = (self.active_project, self.session_id);
        let status = self.status.clone();
        self.drive_daemon_turn(Some(history), project, session, status);
    }

    /// Attach to a turn already running in the daemon (after a GUI restart), so
    /// closing and reopening the window does not lose an in-flight turn.
    pub(super) fn resume_daemon_turn(
        &mut self,
        project: Option<ProjectId>,
        session: Option<SessionId>,
    ) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.daemon_approval_tx = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = "reattached to a running turn".into();
        self.drive_daemon_turn(None, project, session, self.status.clone());
    }

    /// Ask the daemon whether a turn is still running and, if so, attach to it.
    /// Runs once at startup so a restarted GUI picks up an in-flight turn.
    pub(super) fn reattach_daemon_turn(&mut self) {
        let status = match self.daemon_client.as_mut() {
            Some(client) => match self.rt.block_on(client.agent_status()) {
                Ok(status) => status,
                Err(_) => return,
            },
            None => return,
        };
        if !status.active {
            return;
        }
        let (Some(project), Some(session)) = (status.project_id, status.session_id) else {
            return;
        };

        // Show the history the turn started from (including the user's just-sent
        // message) so the reattached chat is immediately correct.
        if !status.input.is_empty() {
            self.chat = status.input;
        }
        self.active_project = Some(project);
        self.session_id = Some(session);
        self.show_home = false;
        self.show_settings = false;
        self.ensure_open_chat(session);
        tracing::info!(%session, "reattached to a running daemon turn");
        self.resume_daemon_turn(Some(project), Some(session));
    }

    /// Shared driver: either `agent_start`s a new turn (`history` is `Some`) or
    /// attaches to the current one (`history` is `None`), then polls the journal
    /// from `0` so a late client replays the whole turn.
    pub(super) fn drive_daemon_turn(
        &mut self,
        history: Option<Vec<Message>>,
        project: Option<ProjectId>,
        session: Option<SessionId>,
        status: String,
    ) {
        let provider = self.provider_id.clone();
        let model = self.model.clone();
        let root = self.active_project_path().display().to_string();
        let mode = match self.mode {
            AgentMode::Auto => "auto",
            AgentMode::Ask => "ask",
            AgentMode::Plan => "plan",
        }
        .to_string();

        let cancel = self.cancel.clone();
        let budget = self.input_budget();
        let fold = self.fold_params();
        let (tx, rx) = std::sync::mpsc::channel::<UiMsg>();
        let ui_tx: Sender<UiMsg> = tx;
        let (approval_tx, approval_rx) = std::sync::mpsc::channel::<bool>();
        self.daemon_approval_tx = Some(approval_tx);
        self.status = status;

        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = ui_tx.send(UiMsg::Done(Err(err.to_string())));
                    return;
                }
            };

            runtime.block_on(async move {
                use ide_server::proto::CoreClient;

                let mut client =
                    match CoreClient::connect(ide_server::transport::DEFAULT_PIPE).await {
                        Ok(client) => client,
                        Err(err) => {
                            let _ = ui_tx.send(UiMsg::Done(Err(format!(
                                "daemon not reachable: {err} (start rushd or unset RUSH_DAEMON)"
                            ))));
                            return;
                        }
                    };

                if let Some(history) = history {
                    if let Err(err) = client
                        .agent_start(
                            &provider,
                            &model,
                            &root,
                            &history,
                            Some(&mode),
                            project,
                            session,
                            Some(budget),
                            Some(fold),
                        )
                        .await
                    {
                        let _ = ui_tx.send(UiMsg::Done(Err(err)));
                        return;
                    }
                }

                let mut stopping = false;
                // The prompt last shown to the UI, so each is forwarded once.
                let mut shown: Option<ide_server::turns::ApprovalView> = None;
                // Replay from the start of the journal (reattach) or from where
                // this connection left off; both start at 0 for a fresh turn.
                let mut seq = 0usize;
                loop {
                    if !stopping && cancel.load(Ordering::SeqCst) {
                        stopping = true;
                        let _ = client.agent_stop().await;
                    }
                    match client.agent_poll(seq).await {
                        Ok(poll) => {
                            for event in poll.events {
                                if ui_tx.send(UiMsg::Event(event)).is_err() {
                                    return;
                                }
                            }
                            seq = poll.seq;
                            // Surface a newly blocked tool to the UI.
                            if poll.approval != shown {
                                if let Some(view) = &poll.approval {
                                    if ui_tx.send(UiMsg::Approval(view.clone())).is_err() {
                                        return;
                                    }
                                }
                                shown = poll.approval.clone();
                            }
                            // Carry the user's decision back to the daemon.
                            if let Ok(decision) = approval_rx.try_recv() {
                                if client.agent_approve(decision).await.is_err() {
                                    return;
                                }
                            }
                            if poll.done {
                                let result = match poll.messages {
                                    Some(Ok(messages)) => Ok(messages),
                                    Some(Err(err)) => Err(err),
                                    None => Err("daemon turn ended without a result".into()),
                                };
                                let _ = ui_tx.send(UiMsg::Done(result));
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = ui_tx.send(UiMsg::Done(Err(err)));
                            return;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            });
        });

        self.rx = Some(rx);
    }

    pub(super) fn stop_agent(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        // Unblock a tool that is waiting on approval so the stop takes effect.
        if let Some(pending) = self.pending_approval.take() {
            pending.responder.send(false);
        }
        self.status = "stopping…".into();
    }

    pub(super) fn poll_agent(&mut self) {
        let messages: Vec<UiMsg> = match &self.rx {
            Some(rx) => {
                let mut out = Vec::new();
                while let Ok(msg) = rx.try_recv() {
                    out.push(msg);
                }
                out
            }
            None => return,
        };

        for msg in messages {
            match msg {
                UiMsg::Event(event) => match event {
                    AgentEvent::TextDelta(delta) => self.streaming.push_str(&delta),
                    AgentEvent::ReasoningDelta(delta) => self.reasoning.push_str(&delta),
                    AgentEvent::ToolCall { id, name, input } => {
                        if name == "todo_write" {
                            if let Ok(todos) = ide_agent::parse_todos(&input) {
                                self.plan = todos;
                            }
                        }
                        let (verb, target) = describe_tool(&name, &input);
                        self.activity.push(Activity {
                            id,
                            verb,
                            target,
                            done: None,
                        });
                    }
                    AgentEvent::ToolResult { id, is_error, .. } => {
                        if let Some(row) = self.activity.iter_mut().find(|row| row.id == id) {
                            row.done = Some(!is_error);
                        }
                    }
                    AgentEvent::Restart { reason } => {
                        self.streaming.clear();
                        self.reasoning.clear();
                        self.activity.clear();
                        self.status = format!("rotating key: {reason}");
                        self.retrying = Some(reason);
                    }
                    AgentEvent::Usage(usage) => {
                        self.turn_usage.input_tokens += usage.input_tokens;
                        self.turn_usage.output_tokens += usage.output_tokens;
                        self.turn_usage.cache_read_tokens += usage.cache_read_tokens;
                        self.turn_usage.cache_write_tokens += usage.cache_write_tokens;
                        // Each `Usage` is one request; the latest one is the
                        // context the model is currently holding.
                        if usage.input_tokens > 0 {
                            self.context_used = usage.input_tokens;
                        }
                    }
                    AgentEvent::Estimate(estimate) => {
                        self.last_estimate = Some(estimate);
                    }
                    AgentEvent::TurnDone => {}
                    AgentEvent::Error(err) => self.report_error(format!("agent error: {err}")),
                },
                UiMsg::Approval(view) => {
                    if self.pending_approval.is_none() {
                        if let Some(tx) = self.daemon_approval_tx.clone() {
                            self.status = format!("approval needed: {}", view.tool);
                            self.pending_approval = Some(PendingApproval {
                                tool: view.tool,
                                path: view.path,
                                preview: view.preview,
                                responder: ApprovalSink::Daemon(tx),
                            });
                        }
                    }
                }
                UiMsg::Done(result) => {
                    self.busy = false;
                    self.rx = None;
                    self.approval_rx = None;
                    self.daemon_approval_tx = None;
                    self.streaming.clear();
                    self.reasoning.clear();
                    self.activity.clear();
                    self.turn_started = None;
                    self.last_usage = Some(self.turn_usage);
                    // Fold this turn's usage into the running cost estimate.
                    if let Some((price_in, price_out)) = self
                        .core
                        .config()
                        .model_price(&self.provider_id, &self.model)
                    {
                        self.session_cost += self.turn_usage.input_tokens as f64 * price_in
                            + self.turn_usage.output_tokens as f64 * price_out;
                    }

                    let stopped = matches!(&result, Err(err) if err.contains("stopped"));
                    self.retrying = None;
                    self.retry_available = !stopped && result.is_err();
                    if let Err(err) = &result {
                        if !stopped {
                            self.last_turn_error = Some(err.clone());
                        }
                    }

                    match result {
                        Ok(messages) => {
                            self.chat = messages;
                            if let (Some(project), Some(session)) =
                                (self.active_project, self.session_id)
                            {
                                if let Err(err) =
                                    self.persist_messages(project, session, self.chat.clone())
                                {
                                    self.report_error(format!("session save failed: {err}"));
                                }
                            }
                            self.refresh_git();
                            self.collect_changes();
                            if !stopped {
                                self.status = "ready".into();
                            }
                        }
                        Err(err) => {
                            if stopped {
                                self.status = "stopped".into();
                            } else {
                                self.report_error(format!("error: {err}"));
                            }
                        }
                    }

                    if !self.queued.is_empty() {
                        let next = self.queued.remove(0);
                        self.start_turn(next.content);
                    }
                }
            }
        }
    }

    pub(super) fn poll_mcp(&mut self) {
        let received = match &self.mcp_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        let Some(result) = received else {
            return;
        };

        self.mcp_rx = None;
        self.core.install_mcp(result.direct, result.discovery);
        let tools = self.core.tool_count();
        if result.errors.is_empty() {
            self.status = format!("mcp connected — {tools} tools available");
        } else {
            let failed = result
                .errors
                .iter()
                .map(|(server, _)| server.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            self.report_error(format!("mcp partial ({tools} tools); failed: {failed}"));
            for (server, err) in &result.errors {
                tracing::warn!(server = %server, error = %err, "mcp server failed");
            }
        }
    }

    pub(super) fn poll_approval(&mut self) {
        if self.pending_approval.is_some() {
            return;
        }
        let received = match &self.approval_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(request) = received {
            self.status = format!("approval needed: {}", request.tool);
            self.pending_approval = Some(PendingApproval {
                tool: request.tool,
                path: request.path,
                preview: request.preview,
                responder: ApprovalSink::Local(request.responder),
            });
        }
    }

    pub(super) fn approval_window(&mut self, ctx: &egui::Context) {
        let Some(request) = self.pending_approval.as_ref() else {
            return;
        };

        let (tier, tier_color) = approval_tier(&request.tool);
        let destructive = tier == "Destructive";
        let tool = request.tool.clone();
        let allow_prefix = request.path.as_deref().map(path_prefix);
        let mut decision: Option<bool> = None;
        let mut allow_tool = false;
        let mut allow_path = false;

        let _close = modal(ctx, "approval", "Approval needed", 640.0, |ui| {
            egui::Frame::NONE
                .fill(if destructive {
                    egui::Color32::from_rgb(46, 22, 26)
                } else {
                    theme::PANEL_ALT
                })
                .corner_radius(egui::CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tier.to_string())
                                .strong()
                                .color(tier_color)
                                .size(12.0),
                        );
                        ui.label(egui::RichText::new(&request.tool).strong().size(13.0));
                        if let Some(path) = &request.path {
                            ui.label(egui::RichText::new(path).color(theme::MUTED).size(11.5));
                        }
                    });
                });

            ui.add_space(6.0);
            if destructive {
                ui.label(
                    egui::RichText::new("This action may not be reversible.")
                        .color(theme::DANGER)
                        .size(11.5),
                );
                ui.add_space(4.0);
            }

            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(request.preview.as_str())
                            .monospace()
                            .size(11.5),
                    );
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Approve").clicked() {
                    decision = Some(true);
                }
                if theme::ghost_button(ui, "Deny").clicked() {
                    decision = Some(false);
                }
                if ui
                    .small_button("Always allow this tool")
                    .on_hover_text(format!("Never ask again for `{tool}`"))
                    .clicked()
                {
                    allow_tool = true;
                    decision = Some(true);
                }
                if let Some(prefix) = &allow_prefix {
                    if ui
                        .small_button("Always allow here")
                        .on_hover_text(format!("Never ask again for `{tool}` under `{prefix}`"))
                        .clicked()
                    {
                        allow_path = true;
                        decision = Some(true);
                    }
                }
            });
        });

        if let Some(approved) = decision {
            if allow_tool {
                {
                    let list = &mut self.core.config_mut().allowed_tools;
                    if !list.iter().any(|name| name == &tool) {
                        list.push(tool.clone());
                    }
                }
            }
            if allow_path {
                if let Some(prefix) = &allow_prefix {
                    let entry = format!("{tool}:{prefix}");
                    let list = &mut self.core.config_mut().allowed_paths;
                    if !list.iter().any(|existing| existing == &entry) {
                        list.push(entry);
                    }
                }
            }
            if allow_tool || allow_path {
                self.save_config();
            }
            if let Some(request) = self.pending_approval.take() {
                request.responder.send(approved);
            }
            self.status = match (approved, allow_tool, allow_path) {
                (true, true, _) => format!("approved · always allow {tool}"),
                (true, false, true) => {
                    format!("approved · always allow {tool} here")
                }
                (true, false, false) => "approved".into(),
                (false, _, _) => "denied".into(),
            };
        }
    }
}
