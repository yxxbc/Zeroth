//! The `/login` flow's boundary half: opening it with the choices the provider
//! file and the key store between them decide, testing a local server's
//! connection on a worker, and persisting what passed. See
//! `docs/providers/llm.md` and `docs/providers/local-models.md`.

use zeroth::app::{ServerTest, ToastKind};
use zeroth::llm;
use zeroth::stream::CancelToken;

use super::Session;
use super::workers::{DeviceEvent, spawn_server_test};

impl Session<'_> {
    /// `/login` (`docs/providers/llm.md`): open the inline onboarding over the
    /// providers a key can be pasted for and the local servers a connection
    /// can be tested against — each row's ✓ reflecting real resolution. The
    /// hint names the real `.env` path. The file is re-read first, so a
    /// provider added to it since startup is a row already
    /// (`docs/providers/user-providers.md`).
    pub(crate) fn open_key_onboarding(&mut self) {
        self.reload_providers();
        let providers = self.conversation.models.provider_choices();
        let locals = self.conversation.models.local_choices();
        let env_path = self.conversation.models.env_path_display().to_string();
        self.conversation
            .app
            .open_key_onboarding(providers, locals, env_path);
    }

    pub(crate) fn open_logout(&mut self) {
        self.conversation.cancel_device_login();
        self.open_key_onboarding();
        self.conversation
            .app
            .open_connection_manager(self.conversation.models.connection_choices());
    }

    pub(crate) fn logout_provider(&mut self, provider: &str) -> std::io::Result<()> {
        let active = self
            .conversation
            .models
            .active_provider()
            .is_some_and(|active| {
                self.conversation.models.key_env(active)
                    == self.conversation.models.key_env(provider)
            });
        let (name, _tokens) = match self.conversation.models.disconnect_provider(provider) {
            Ok(result) => result,
            Err(reason) => {
                self.toast(reason, ToastKind::Error);
                return Ok(());
            }
        };
        self.conversation.cancel_device_login();
        if active {
            self.conversation.agent_registry.kill_all();
            self.conversation.registry.kill_all();
            self.conversation.registry.clear_notices();
            if self.conversation.app.turn_active() {
                self.interrupt_for_logout()?;
            }
        }
        self.conversation.app.close_key_onboarding();
        self.sync_backend_info();
        self.toast(zeroth::i18n::tui::disconnected(&name), ToastKind::Info);
        Ok(())
    }

    /// Enter on a local server's page: test the connection on a worker — the
    /// server's model listing, fetched the way `/model` will fetch it — before
    /// anything is saved. An address that is no URL at all is answered at
    /// once, with no request made. See `docs/providers/local-models.md`.
    pub(crate) fn test_local_server(&mut self, provider: &str, test: ServerTest) {
        self.conversation.cancel_device_login();
        let Some((name, example, cfg)) =
            self.conversation.models.local_test_config(provider, &test)
        else {
            let verdict = llm::local::Verdict::Failed(zeroth::i18n::tui::provider_gone(provider));
            self.finish_server_test(&test, verdict);
            return;
        };
        let Some(label) = llm::local::server_label(&cfg.api_base) else {
            let verdict = llm::local::unusable_address(&test.host, &example);
            self.finish_server_test(&test, verdict);
            return;
        };
        let cancel = CancelToken::new();
        self.conversation.device_cancel = Some(cancel.clone());
        spawn_server_test(
            cfg,
            name,
            label,
            test,
            cancel,
            self.conversation.device_tx.clone(),
        );
    }

    /// A connection test's verdict reached the page. A pass closes the flow
    /// and saves what passed — the address, and a token typed for it — to the
    /// same `.env` store a pasted key lands in, so `/model`, the ✓ and the
    /// next launch all find it; anything else the page shows itself. An
    /// answer to a test the page moved on from changes nothing.
    fn finish_server_test(&mut self, test: &ServerTest, verdict: llm::local::Verdict) {
        // The page changed either way, and nothing else schedules its frame:
        // a test has no ticking chain of its own.
        self.frame.schedule_frame();
        let Some(save) = self.conversation.app.finish_server_test(test, verdict) else {
            return;
        };
        self.conversation.cancel_device_login();
        for (var, value) in &save.env {
            if let Err(reason) = self.conversation.models.save_api_key(var, value) {
                self.toast(reason, ToastKind::Error);
                return;
            }
        }
        // A shell that exports the variable keeps the session where it
        // points, whatever passed here: say so rather than confirm a
        // connection the session will not use.
        let overridden: Vec<String> = save
            .env
            .iter()
            .filter(|(var, value)| {
                self.conversation
                    .models
                    .exported_overrides(&save.provider, var, value)
            })
            .map(|(var, _)| var.clone())
            .collect();
        match save.overridden_notice(&overridden) {
            Some(notice) => self.toast(notice, ToastKind::Error),
            None => self.toast(save.confirmation(), ToastKind::Info),
        }
    }

    /// A worker reported: a local server's connection test and its verdict.
    pub(crate) fn on_device_event(&mut self, event: DeviceEvent) {
        match event {
            DeviceEvent::Tested { test, verdict } => self.finish_server_test(&test, verdict),
        }
    }
}

impl super::conversation::Conversation {
    /// Reap a running test's worker, if any. Idempotent — Esc, Ctrl+C and a
    /// completed flow all land here.
    pub(crate) fn cancel_device_login(&mut self) {
        if let Some(cancel) = self.device_cancel.take() {
            cancel.cancel();
        }
        self.device_expires = None;
    }
}
