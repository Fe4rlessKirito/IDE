//! Integrations + model manager dialogs, provider probes, model fetching and metadata/update polling.

use super::*;

impl RushApp {
    pub(super) fn poll_probe(&mut self) {
        while let Ok((provider, result)) = self.probe_rx.try_recv() {
            self.probe_status = Some((provider, result));
        }
    }

    pub(super) fn start_probe(&mut self) {
        let id = self.settings_provider.clone();
        if self.core.provider_config(&id).is_none() {
            self.probe_status = Some((id, "unknown provider".into()));
            return;
        }

        let model = self.model.clone();
        let tx = self.probe_tx.clone();
        self.probe_status = Some((id.clone(), "testing…".into()));

        if self.daemon {
            // Thin client: the daemon owns the providers, so it runs the probe
            // and the API key never leaves the daemon. No in-process fallback.
            self.rt.spawn(async move {
                let result = match ide_server::proto::CoreClient::connect(
                    ide_server::transport::DEFAULT_PIPE,
                )
                .await
                {
                    Ok(mut daemon) => match daemon.probe(&id, &model).await {
                        Ok(message) => message,
                        Err(err) => format!("error: {err}"),
                    },
                    Err(err) => format!("error: {err}"),
                };
                let _ = tx.send((id, result));
            });
            return;
        }

        // In-process mode (`RUSH_DAEMON=0` / the demo harness).
        let Some(client) = self.core.provider_client(&id) else {
            self.probe_status = Some((id, "unknown provider".into()));
            return;
        };
        let Some(credentials) = self.core.probe_credentials(&id) else {
            self.probe_status = Some((id, "no API key configured".into()));
            return;
        };
        self.rt.spawn(async move {
            let result = match client.probe(&credentials, &model).await {
                Ok(message) => message,
                Err(err) => format!("error: {err}"),
            };
            let _ = tx.send((id, result));
        });
    }

    /// Re-fetch the provider's model list. Returns `true` when it instead opened
    /// the Integrations manager because the provider has no API key yet.
    pub(super) fn fetch_models(&mut self) -> bool {
        let id = self.provider_id.clone();
        if self.core.provider_config(&id).is_none() {
            self.report_error("unknown provider");
            return false;
        }
        if !self.daemon && self.core.probe_credentials(&id).is_none() {
            // In-process mode with no key. There are no accounts — take the user
            // to the Integrations manager to connect it.
            self.open_integrations_for(&id);
            return true;
        }
        self.status = format!("fetching models for {id}…");
        self.spawn_models_fetch(&id);
        false
    }

    /// Fetch a provider's model list. In daemon mode this is always over the pipe
    /// (the daemon owns the providers); the in-process provider client is used
    /// only when the daemon is disabled.
    pub(super) fn spawn_models_fetch(&mut self, id: &str) {
        let tx = self.models_tx.clone();
        let id = id.to_string();
        if self.daemon {
            self.rt.spawn(async move {
                let result = match ide_server::proto::CoreClient::connect(
                    ide_server::transport::DEFAULT_PIPE,
                )
                .await
                {
                    Ok(mut daemon) => daemon.list_models(&id).await,
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send((id, result));
            });
            return;
        }
        let client = self.core.provider_client(&id);
        let credentials = self.core.probe_credentials(&id);
        self.rt.spawn(async move {
            let result = match (client, credentials) {
                (Some(client), Some(credentials)) => client
                    .list_models(&credentials)
                    .await
                    .map_err(|err| err.to_string()),
                _ => Err("no provider client available".to_string()),
            };
            let _ = tx.send((id, result));
        });
    }

    /// Check GitHub for a newer release (in-app update check). The repository is
    /// `UiPrefs::update_repo` (`owner/name`); empty disables the check.
    pub(super) fn check_for_updates(&mut self) {
        let repo = self.core.config().ui.update_repo.trim().to_string();
        if repo.is_empty() {
            self.report_error("Set an update repository in Settings → About");
            return;
        }
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.status = format!("checking {repo} for updates…");
        let tx = self.update_tx.clone();
        self.rt.spawn(async move {
            let result = fetch_latest_tag(&repo).await;
            let _ = tx.send(result);
        });
    }

    pub(super) fn poll_update(&mut self) {
        while let Ok(result) = self.update_rx.try_recv() {
            self.update_checking = false;
            let current = env!("CARGO_PKG_VERSION");
            match result {
                Ok(tag) => {
                    if is_newer_version(&tag, current) {
                        self.status = format!("Update available: {tag} (you have v{current})");
                    } else {
                        self.status = format!("Up to date (v{current})");
                    }
                }
                Err(err) => self.report_error(format!("update check: {err}")),
            }
        }
    }

    pub(super) fn poll_models(&mut self) {
        while let Ok((provider, result)) = self.models_rx.try_recv() {
            self.models_fetching.remove(&provider);
            match result {
                Ok(mut models) => {
                    models.dedup();
                    self.models_cache.insert(provider.clone(), models.clone());
                    if provider == self.provider_id {
                        self.status = format!("{} models", models.len());
                        self.models = models;
                    }
                }
                Err(err) => {
                    if provider == self.provider_id {
                        self.report_error(format!("models: {err}"));
                    }
                }
            }
        }
    }

    /// Kick off a background model fetch for one provider (skip if it has no
    /// API key, no client, or a fetch is already running).
    pub(super) fn fetch_models_for(&mut self, id: &str) {
        if self.models_fetching.contains(id) || self.models_cache.contains_key(id) {
            return;
        }
        if self.core.provider_config(id).is_none() {
            return;
        }
        // In-process mode needs a usable key; in daemon mode the daemon decides.
        if !self.daemon && self.core.probe_credentials(id).is_none() {
            return;
        }
        self.models_fetching.insert(id.to_string());
        self.spawn_models_fetch(id);
    }

    /// Fetch metadata (context window, modalities, capabilities) for models.
    /// OpenRouter publishes it publicly; the result is cached in
    /// `Config::model_meta` and matched to other providers by model name.
    pub(super) fn fetch_model_metadata(&mut self) {
        if self.meta_fetching || self.meta_fetched {
            return;
        }
        self.meta_fetching = true;
        let tx = self.meta_tx.clone();
        self.rt.spawn(async move {
            let result = fetch_openrouter_metadata().await;
            let _ = tx.send(result);
        });
    }

    pub(super) fn poll_model_metadata(&mut self) {
        while let Ok(result) = self.meta_rx.try_recv() {
            self.meta_fetching = false;
            self.meta_fetched = true;
            match result {
                Ok(entries) => {
                    {
                        let config = self.core.config_mut();
                        for (key, meta) in entries {
                            config.model_meta.insert(key, meta);
                        }
                    }
                    self.save_config();
                    tracing::info!("model metadata updated");
                }
                Err(err) => tracing::warn!(error = %err, "model metadata fetch failed"),
            }
        }
    }

    /// Fetch models for every connected provider so Manage models can list them.
    pub(super) fn fetch_all_models(&mut self) {
        self.fetch_model_metadata();
        for provider in self.core.provider_ids() {
            self.fetch_models_for(&provider);
        }
    }

    /// Open the Integrations manager, focused on connecting `id` when it is a
    /// known service (otherwise the list).
    pub(super) fn open_integrations_for(&mut self, id: &str) {
        self.show_integrations = true;
        self.integrations_query.clear();
        self.settings_provider = id.to_string();
        if let Some(integration) = find_integration(id) {
            self.connect_key = self
                .core
                .provider_config(id)
                .and_then(|provider| {
                    provider
                        .accounts
                        .first()
                        .and_then(|account| account.api_key.clone())
                })
                .unwrap_or_default();
            self.connect_provider = Some(integration.id.to_string());
        } else {
            self.connect_provider = None;
        }
    }

    /// The Integrations manager: connect providers (API-key env vars).
    pub(super) fn integrations_modal(&mut self, ctx: &egui::Context) {
        if !self.show_integrations {
            return;
        }
        let width = 660.0_f32.min(ctx.screen_rect().width() - 48.0);

        // Sub-view: connect one provider.
        if let Some(id) = self.connect_provider.clone() {
            let integration = find_integration(&id);
            let name = integration
                .map(|i| i.name.to_string())
                .unwrap_or_else(|| pretty_provider(&id));
            let env_name = self.core.provider_config(&id).and_then(|provider| {
                provider
                    .accounts
                    .first()
                    .and_then(|account| account.api_key_env.clone())
            });
            let connected = self
                .core
                .provider_config(&id)
                .map(|provider| !provider.accounts.is_empty())
                .unwrap_or(false);
            let mut back = false;
            let mut connect = false;
            let mut test = false;
            let mut manage = false;
            let title = format!("Connect {name}");
            let closed = modal(ctx, "integrations-connect", &title, width, |ui| {
                ui.label(
                    egui::RichText::new(format!("Connect {name} to use its models in the agent."))
                        .color(theme::MUTED)
                        .size(11.5),
                );
                ui.add_space(12.0);
                ui.label(egui::RichText::new("API key").strong().size(12.5));
                ui.add(
                    egui::TextEdit::singleline(&mut self.connect_key)
                        .password(true)
                        .hint_text("Paste your API key")
                        .desired_width(f32::INFINITY),
                );
                match &env_name {
                    Some(env) => ui.label(
                        egui::RichText::new(format!(
                            "Currently using {env} from your environment. Paste a key to replace it."
                        ))
                        .color(theme::MUTED)
                        .size(10.5),
                    ),
                    None => ui.label(
                        egui::RichText::new(
                            "Stored in your local config and sent only to this provider.",
                        )
                        .color(theme::MUTED)
                        .size(10.5),
                    ),
                };
                ui.add_space(12.0);
                if connected {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Test connection").clicked() {
                            test = true;
                        }
                        if let Some((probe_provider, result)) = &self.probe_status {
                            if probe_provider == &id {
                                ui.label(
                                    egui::RichText::new(result).color(theme::MUTED).size(11.5),
                                );
                            }
                        }
                    });
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        back = true;
                    }
                    if connected && ui.button("Manage models").clicked() {
                        manage = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if connected { "Save" } else { "Connect" };
                        if ui.button(label).clicked() {
                            connect = true;
                        }
                    });
                });
            });
            if manage {
                self.show_integrations = false;
                self.show_model_manager = true;
                self.fetch_all_models();
            } else if connect {
                self.connect_integration(&id, self.connect_key.clone());
                self.show_integrations = false;
                self.show_model_manager = true;
                self.fetch_all_models();
            } else if test {
                self.settings_provider = id.clone();
                self.start_probe();
            } else if back {
                self.connect_provider = None;
            } else if closed {
                self.connect_provider = None;
                self.show_integrations = false;
            }
            return;
        }

        // List view.
        let providers = self.core.config().providers.clone();
        let mut open_connect: Option<String> = None;
        let close = modal(ctx, "integrations", "Integrations", width, |ui| {
            ui.label(
                egui::RichText::new("Connect services so the agent can use them.")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                ui.add(
                    egui::TextEdit::singleline(&mut self.integrations_query)
                        .frame(false)
                        .hint_text("Search")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.add_space(4.0);
            ui.separator();
            let q = self.integrations_query.to_lowercase();
            let hit = |name: &str, id: &str| {
                q.is_empty() || name.to_lowercase().contains(&q) || id.to_lowercase().contains(&q)
            };
            let connected_ids: HashSet<String> = providers
                .iter()
                .filter(|p| !p.accounts.is_empty())
                .map(|p| p.id.clone())
                .collect();

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .min_scrolled_height(430.0)
                .max_height(560.0)
                .show(ui, |ui| {
                    let connected: Vec<&ProviderConfig> = providers
                        .iter()
                        .filter(|p| !p.accounts.is_empty())
                        .collect();
                    if !connected.is_empty() {
                        theme::section_label(ui, "Connected");
                        for provider in connected {
                            let name = integration_name(&provider.id);
                            if !hit(&name, &provider.id) {
                                continue;
                            }
                            let badge = match provider.accounts.first() {
                                Some(account) if account.api_key.is_some() => "API key".to_string(),
                                Some(account) => account
                                    .api_key_env
                                    .as_deref()
                                    .filter(|env| !env.is_empty())
                                    .map(|env| format!("${env}"))
                                    .unwrap_or_default(),
                                None => String::new(),
                            };
                            if integration_row(ui, &name, &badge) {
                                open_connect = Some(provider.id.clone());
                            }
                        }
                        ui.add_space(10.0);
                    }

                    for (section, label) in [
                        (IntegrationSection::Popular, "Popular"),
                        (IntegrationSection::Service, "Services"),
                    ] {
                        let rows: Vec<&Integration> = INTEGRATIONS
                            .iter()
                            .filter(|i| {
                                i.section == section
                                    && !connected_ids.contains(i.id)
                                    && hit(i.name, i.id)
                            })
                            .collect();
                        if rows.is_empty() {
                            continue;
                        }
                        theme::section_label(ui, label);
                        for integration in rows {
                            if integration_row(ui, integration.name, "") {
                                open_connect = Some(integration.id.to_string());
                            }
                        }
                        ui.add_space(10.0);
                    }
                });
        });
        if close {
            self.show_integrations = false;
        }
        if let Some(id) = open_connect {
            self.connect_key.clear();
            self.open_integrations_for(&id);
        }
    }

    /// Connect a catalog integration by storing the pasted API key inline.
    pub(super) fn connect_integration(&mut self, id: &str, key: String) {
        let key = key.trim().to_string();
        let integration = find_integration(id);
        let existing_key = self
            .core
            .provider_config(id)
            .map(|provider| {
                provider
                    .accounts
                    .iter()
                    .any(|account| account.resolve_api_key().is_some())
            })
            .unwrap_or(false);
        if key.is_empty() && !existing_key {
            self.report_error("Paste your API key to connect this provider");
            return;
        }
        {
            let cfg = self.core.config_mut();
            if let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == id) {
                if let Some(account) = provider.accounts.first_mut() {
                    if !key.is_empty() {
                        account.api_key = Some(key.clone());
                        account.api_key_env = None;
                    }
                } else {
                    let label = integration.map(|i| i.name).unwrap_or(id);
                    provider
                        .accounts
                        .push(AccountConfig::with_key(label, key.clone()));
                }
            } else if let Some(i) = integration {
                let mut provider = ProviderConfig::new(i.id, i.kind);
                provider.base_url = Some(i.base_url.to_string());
                provider.default_model = Some(i.default_model.to_string());
                provider.rotation = RotationStrategy::Sticky;
                provider
                    .accounts
                    .push(AccountConfig::with_key(i.name, key.clone()));
                cfg.providers.push(provider);
            } else {
                // Never silently drop a key: report that the provider is unknown.
                self.report_error(format!("Unknown provider `{id}` — cannot connect it"));
                return;
            }
        }
        self.save_config();
        self.core.reload_providers();
        self.settings_provider = id.to_string();
        self.connect_provider = None;
        let name = integration.map(|i| i.name).unwrap_or(id);
        self.status = format!("connected {name}");
        self.report_success(format!("Connected {name}"));
        // Make it the active provider so its models load into the selector.
        self.provider_id = id.to_string();
        if let Some(default) = integration.map(|i| i.default_model.to_string()) {
            self.model = default;
        }
        self.models.clear();
        self.models_cache.remove(id);
        self.fetch_models();
    }

    /// Manage models: hide/show each model in the normal selector.
    pub(super) fn model_manager_modal(&mut self, ctx: &egui::Context) {
        if !self.show_model_manager {
            return;
        }
        let width = 780.0_f32.min(ctx.screen_rect().width() - 48.0);
        let mut open_integrations = false;
        let mut collapse_toggle: Option<String> = None;
        let mut toggles: Vec<(String, String, bool)> = Vec::new();

        // Models grouped by the main provider first, then by model vendor.
        let mut grouped: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        for provider in self.core.provider_ids() {
            let mut models = self.provider_models(&provider);
            models.sort();
            models.dedup();
            for model in models {
                let vendor = model_vendor(&provider, &model);
                grouped
                    .entry(provider.clone())
                    .or_default()
                    .entry(vendor)
                    .or_default()
                    .push(model);
            }
        }
        type VendorModels = Vec<(String, Vec<String>)>;
        let mut groups: Vec<(String, VendorModels)> = grouped
            .into_iter()
            .map(|(provider, vendors)| {
                let mut vendors: VendorModels = vendors.into_iter().collect();
                vendors.sort_by_key(|(vendor, _)| vendor.clone());
                for (_, models) in &mut vendors {
                    models.sort();
                }
                (provider, vendors)
            })
            .collect();
        groups.sort_by_key(|(provider, _)| pretty_provider(provider));

        // Per-model metadata: fetched (exact / normalized) layered over family
        // estimates. Built before the modal so the list can show context,
        // modalities and capabilities.
        let meta_map: HashMap<String, ModelMeta> = {
            let config = self.core.config();
            let mut map = HashMap::new();
            for (provider, vendors) in &groups {
                for (_, models) in vendors {
                    for model in models {
                        let mut meta = estimated_model_meta(model);
                        let exact_key = format!("{provider}/{model}");
                        if let Some(exact) = config.model_meta.get(&exact_key) {
                            meta.merge(exact);
                        } else if let Some(normalized) = config
                            .model_meta
                            .get(&format!("model/{}", normalize_model(model)))
                        {
                            // Cross-provider data: modalities/capabilities only;
                            // the aggregator's context window may not apply here.
                            let mut normalized = normalized.clone();
                            normalized.context_tokens = None;
                            meta.merge(&normalized);
                        }
                        map.insert(exact_key, meta);
                    }
                }
            }
            map
        };

        let closed = modal(ctx, "model-manager", "Manage models", width, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Customize which models appear in the model selector.")
                        .color(theme::MUTED)
                        .size(11.5),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("+  Connect an integration").clicked() {
                        open_integrations = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                ui.add(
                    egui::TextEdit::singleline(&mut self.manage_query)
                        .frame(false)
                        .hint_text("Search")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.add_space(4.0);
            ui.separator();

            let q = self.manage_query.to_lowercase();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .min_scrolled_height(430.0)
                .max_height(600.0)
                .show(ui, |ui| {
                    for (provider, vendors) in &groups {
                        let provider_matches =
                            q.is_empty() || pretty_provider(provider).to_lowercase().contains(&q);
                        let visible: Vec<(&String, Vec<&String>)> = vendors
                            .iter()
                            .filter_map(|(vendor, models)| {
                                let models: Vec<&String> = models
                                    .iter()
                                    .filter(|model| {
                                        provider_matches
                                            || vendor.to_lowercase().contains(&q)
                                            || model.to_lowercase().contains(&q)
                                    })
                                    .collect();
                                (!models.is_empty()).then_some((vendor, models))
                            })
                            .collect();
                        if visible.is_empty() {
                            continue;
                        }
                        let total: usize = visible.iter().map(|(_, models)| models.len()).sum();
                        let key = format!("provider:{provider}");
                        let collapsed = self.manage_collapsed.contains(&key);
                        if model_group_header(ui, &pretty_provider(provider), total, collapsed) {
                            collapse_toggle = Some(key);
                        }
                        if collapsed {
                            continue;
                        }
                        for (vendor, models) in visible {
                            if vendor != &pretty_provider(provider) {
                                ui.horizontal(|ui| {
                                    ui.add_space(26.0);
                                    ui.label(
                                        egui::RichText::new(vendor)
                                            .strong()
                                            .size(10.0)
                                            .color(theme::MUTED),
                                    );
                                });
                            }
                            for model in models {
                                let hidden = self.core.config().model_hidden(provider, model);
                                let meta = meta_map.get(&format!("{provider}/{model}"));
                                let detail = meta
                                    .map(|meta| {
                                        let mut lines = Vec::new();
                                        if let Some(tokens) = meta.context_tokens {
                                            lines.push(format!(
                                                "context: {}",
                                                format_tokens(tokens)
                                            ));
                                        }
                                        if let Some(tokens) = meta.max_output_tokens {
                                            lines.push(format!(
                                                "max output: {}",
                                                format_tokens(tokens)
                                            ));
                                        }
                                        if !meta.input.is_empty() {
                                            lines.push(format!("input: {}", meta.input.join(", ")));
                                        }
                                        if !meta.output.is_empty() {
                                            lines.push(format!(
                                                "output: {}",
                                                meta.output.join(", ")
                                            ));
                                        }
                                        lines.push(format!(
                                            "tools: {}",
                                            if meta.tools { "yes" } else { "no" }
                                        ));
                                        lines.push(format!(
                                            "reasoning: {}",
                                            if meta.reasoning { "yes" } else { "no" }
                                        ));
                                        lines.join("\n")
                                    })
                                    .unwrap_or_default();
                                ui.horizontal(|ui| {
                                    ui.add_space(38.0);
                                    ui.vertical(|ui| {
                                        let name = ui.label(
                                            egui::RichText::new(short_model(model))
                                                .size(12.5)
                                                .color(theme::TEXT),
                                        );
                                        if !detail.is_empty() {
                                            name.on_hover_text(&detail);
                                        }
                                        if let Some(meta) = meta {
                                            let summary = meta_summary(meta);
                                            if !summary.is_empty() {
                                                ui.label(
                                                    egui::RichText::new(summary)
                                                        .size(9.5)
                                                        .color(theme::MUTED),
                                                );
                                            }
                                        }
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if toggle_switch(ui, !hidden) {
                                                toggles.push((
                                                    provider.clone(),
                                                    model.clone(),
                                                    // Clicking flips visibility → new hidden state.
                                                    !hidden,
                                                ));
                                            }
                                        },
                                    );
                                });
                            }
                            ui.add_space(4.0);
                        }
                        ui.add_space(6.0);
                    }
                });
        });

        if let Some(provider) = collapse_toggle {
            if !self.manage_collapsed.remove(&provider) {
                self.manage_collapsed.insert(provider);
            }
        }
        if !toggles.is_empty() {
            for (provider, model, now_hidden) in &toggles {
                self.core
                    .config_mut()
                    .set_model_hidden(provider, model, *now_hidden);
            }
            self.save_config();
        }
        if open_integrations {
            self.show_model_manager = false;
            self.show_integrations = true;
            self.integrations_query.clear();
            self.connect_provider = None;
        } else if closed {
            self.show_model_manager = false;
        }
    }
}

pub(super) fn find_integration(id: &str) -> Option<&'static Integration> {
    INTEGRATIONS.iter().find(|i| i.id == id)
}

pub(super) fn integration_name(id: &str) -> String {
    find_integration(id)
        .map(|i| i.name.to_string())
        .unwrap_or_else(|| pretty_provider(id))
}

pub(super) fn parse_openrouter_models(value: &serde_json::Value) -> Vec<(String, ModelMeta)> {
    let strings = |node: Option<&serde_json::Value>| -> Vec<String> {
        node.and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let Some(items) = value.get("data").and_then(serde_json::Value::as_array) else {
        return out;
    };
    for item in items {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let context = item
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                item.pointer("/top_provider/context_length")
                    .and_then(serde_json::Value::as_u64)
            })
            .map(|tokens| tokens as u32);
        let max_output = item
            .pointer("/top_provider/max_completion_tokens")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                item.get("max_completion_tokens")
                    .and_then(serde_json::Value::as_u64)
            })
            .map(|tokens| tokens as u32);
        let input = strings(item.pointer("/architecture/input_modalities"));
        let output = strings(item.pointer("/architecture/output_modalities"));
        let params: Vec<&str> = item
            .get("supported_parameters")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(serde_json::Value::as_str).collect())
            .unwrap_or_default();
        // Prices are USD-per-token strings; `-1` means "unknown".
        let price = |key: &str| -> Option<f64> {
            item.pointer(&format!("/pricing/{key}"))
                .and_then(serde_json::Value::as_str)
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|price| *price >= 0.0)
        };
        let meta = ModelMeta {
            context_tokens: context,
            max_output_tokens: max_output,
            input,
            output,
            tools: params.contains(&"tools"),
            reasoning: params.contains(&"reasoning") || params.contains(&"include_reasoning"),
            prompt_price: price("prompt"),
            completion_price: price("completion"),
        };
        out.push((format!("openrouter/{id}"), meta.clone()));
        out.push((format!("model/{}", normalize_model(id)), meta));
    }
    out
}

/// Best-effort capabilities for a model when no catalogue entry matches.
pub(super) fn estimated_model_meta(model: &str) -> ModelMeta {
    let lower = model.to_ascii_lowercase();
    let o_series = lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("o5");
    let mut meta = ModelMeta {
        context_tokens: ide_core::config::estimated_context(model),
        ..Default::default()
    };
    if lower.contains("dall-e")
        || lower.contains("gpt-image")
        || lower.contains("flux")
        || lower.contains("stable-diffusion")
    {
        meta.input = vec!["text".into()];
        meta.output = vec!["image".into()];
    } else if lower.contains("claude") {
        meta.input = vec!["text".into(), "image".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = true;
    } else if lower.contains("gemini") {
        meta.input = vec![
            "text".into(),
            "image".into(),
            "audio".into(),
            "video".into(),
        ];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = true;
    } else if lower.contains("gpt") || o_series {
        meta.input = vec!["text".into(), "image".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = o_series;
    } else if lower.contains("grok")
        || lower.contains("llama")
        || lower.contains("qwen")
        || lower.contains("mistral")
        || lower.contains("gemma")
    {
        meta.input = vec!["text".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
    } else {
        meta.input = vec!["text".into()];
        meta.output = vec!["text".into()];
    }
    meta
}

/// Compact metadata line for the Manage-models list.
pub(super) fn meta_summary(meta: &ModelMeta) -> String {
    let mut parts = Vec::new();
    if let Some(tokens) = meta.context_tokens {
        parts.push(format_tokens(tokens));
    }
    if !meta.input.is_empty() {
        parts.push(format!("in {}", meta.input.join("+")));
    }
    if !meta.output.is_empty() && meta.output != vec!["text".to_string()] {
        parts.push(format!("out {}", meta.output.join("+")));
    }
    if meta.tools {
        parts.push("tools".into());
    }
    if meta.reasoning {
        parts.push("reasoning".into());
    }
    parts.join(" · ")
}

pub(super) const INTEGRATIONS: &[Integration] = &[
    Integration {
        id: "anthropic",
        name: "Anthropic",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com",
        default_model: "claude-sonnet-4-5",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "openai",
        name: "OpenAI",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "openrouter",
        name: "OpenRouter",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4.5",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "google",
        name: "Google Gemini",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "gemini-2.5-flash",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "github-copilot",
        name: "GitHub Copilot",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.githubcopilot.com",
        default_model: "gpt-4o",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "ollama",
        name: "Ollama (local)",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "http://localhost:11434/v1",
        default_model: "qwen2.5-coder:14b",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "nvidia",
        name: "Nvidia",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://integrate.api.nvidia.com/v1",
        default_model: "meta/llama-3.1-70b-instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "baseten",
        name: "Baseten",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://bridge.baseten.co/v1/direct",
        default_model: "meta-llama/Llama-3.1-70B-Instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "together",
        name: "Together",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.together.xyz/v1",
        default_model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "groq",
        name: "Groq",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.groq.com/openai/v1",
        default_model: "llama-3.3-70b-versatile",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "deepseek",
        name: "DeepSeek",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "fireworks",
        name: "Fireworks",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.fireworks.ai/inference/v1",
        default_model: "accounts/fireworks/models/llama-v3p1-70b-instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "xai",
        name: "xAI",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.x.ai/v1",
        default_model: "grok-2-latest",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "mistral",
        name: "Mistral",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.mistral.ai/v1",
        default_model: "mistral-large-latest",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "cerebras",
        name: "Cerebras",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.cerebras.ai/v1",
        default_model: "llama3.1-70b",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "perplexity",
        name: "Perplexity",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.perplexity.ai",
        default_model: "sonar",
        section: IntegrationSection::Service,
    },
];
