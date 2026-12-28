//! Shared `zmodel` reducer harness for integration tests.

#![allow(dead_code)]

use serde_json::{Value, json};
use zapi::{RegisterResponse, ZulipEventEnvelope};
use zmodel::{AccountId, AccountState, AppState, Effect, ModelInput, QueueReset, reduce};

pub fn test_account_id() -> AccountId {
    AccountId("acct-test".to_owned())
}

pub struct BaseClient {
    pub app: AppState,
    pub next_event: i64,
}

impl BaseClient {
    pub fn new(account: AccountId, realm_url: &str, now_ms: u64) -> Self {
        Self {
            app: AppState {
                accounts: vec![AccountState::new(account.clone(), realm_url)],
                active_account: Some(account),
                now_ms,
                unix_secs: 0,
            },
            next_event: 0,
        }
    }

    pub fn acct(&self) -> &AccountState {
        &self.app.accounts[0]
    }

    pub fn acct_mut(&mut self) -> &mut AccountState {
        &mut self.app.accounts[0]
    }

    pub fn run(&mut self, input: ModelInput) -> Vec<Effect> {
        reduce(&mut self.app, input)
    }

    pub fn register_value(
        &mut self,
        account: AccountId,
        raw: Value,
        planned_replacement: bool,
    ) -> Vec<Effect> {
        let register: RegisterResponse = match serde_json::from_value(raw) {
            Ok(register) => register,
            Err(err) => panic!("invalid register json: {err}"),
        };
        self.run(ModelInput::QueueReset(QueueReset {
            account,
            register: Box::new(register),
            planned_replacement,
        }))
    }

    pub fn event(&mut self, account: AccountId, mut event: Value) -> Vec<Effect> {
        self.next_event += 1;
        event["id"] = json!(self.next_event);
        let envelope: ZulipEventEnvelope = match serde_json::from_value(event) {
            Ok(envelope) => envelope,
            Err(err) => panic!("invalid event json: {err}"),
        };
        self.run(ModelInput::Server(account, envelope))
    }
}
