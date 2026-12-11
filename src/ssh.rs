use std::{path::PathBuf, sync::Arc, time::Duration};

use russh::{
    ChannelMsg,
    client::{self, Prompt},
    keys::{self, PublicKeyOrCertificate, ssh_encoding::bytes::Bytes},
};
use tokio::sync::{mpsc, oneshot};

use crate::known_hosts;

#[derive(Debug, Clone)]
pub enum HostKeyStatus {
    NewHost,
    KeyChanged,
    Certificate,
    Error(String),
}

#[derive(Debug)]
pub enum SshEvent {
    Connected,
    Verification {
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        status: HostKeyStatus,
        resp_tx: oneshot::Sender<bool>,
    },
    KeyboardInteractiveRequest {
        name: String,
        instruction: String,
        prompts: Vec<Prompt>,
        resp_tx: oneshot::Sender<Vec<String>>,
    },
    Output(Bytes),
    ExitStatus(u32),
    ExitSignal {
        signal: String,
        message: String,
    },
    Close,
    Error(String),
}

#[derive(Clone, Debug)]
pub enum SshInput {
    Data(Vec<u8>),
    Resize { cols: u16, lines: u16 },
}

struct Handler {
    known_hosts_path: PathBuf,
    host: String,
    port: u16,
    tx: mpsc::Sender<SshEvent>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (key_to_check, key_type, fingerprint) = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let fp = key.fingerprint(keys::HashAlg::Sha256).to_string();
                (Some(key), key.algorithm().to_string(), fp)
            }
            PublicKeyOrCertificate::Certificate(cert) => {
                let fp = format!("Certificate (algorithm: {})", cert.algorithm());
                (None, "certificate".to_string(), fp)
            }
        };

        let status = if let Some(key) = key_to_check {
            match keys::known_hosts::check_known_hosts_path(
                &self.host,
                self.port,
                key,
                &self.known_hosts_path,
            ) {
                Ok(true) => return Ok(true),
                Ok(false) => HostKeyStatus::NewHost,
                Err(keys::Error::KeyChanged { .. }) => HostKeyStatus::KeyChanged,
                Err(e) => HostKeyStatus::Error(e.to_string()),
            }
        } else {
            HostKeyStatus::Certificate
        };

        let (resp_tx, resp_rx) = oneshot::channel();
        let request = SshEvent::Verification {
            host: self.host.clone(),
            port: self.port,
            key_type,
            fingerprint,
            status,
            resp_tx,
        };

        if self.tx.send(request).await.is_err() {
            return Ok(false); // Канал закрыт, прервыаем подключение
        }

        let response = resp_rx.await.map_err(|_| russh::Error::Disconnect)?;

        if response {
            if let Some(key) = key_to_check {
                if let Err(err) =
                    known_hosts::trust(&self.known_hosts_path, &self.host, self.port, key)
                {
                    log::warn!("Не удалось сохранить ключ хоста: {:#}", err)
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[derive(Debug, Clone)]
pub struct SshParams {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub private_key_path: Option<PathBuf>,
    pub private_key_passphrase: Option<String>,

    pub columns: u32,
    pub lines: u32,
}

async fn run_ssh(
    params: SshParams,
    tx: mpsc::Sender<SshEvent>,
    stdin_rx: &mut mpsc::UnboundedReceiver<SshInput>,
) -> anyhow::Result<()> {
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    });

    let Some(known_hosts_path) = known_hosts::default_path() else {
        anyhow::bail!("Не удалось определить путь для known_hosts");
    };

    let handler = Handler {
        known_hosts_path,
        host: params.host.clone(),
        port: params.port,
        tx: tx.clone(),
    };

    let mut handle = tokio::time::timeout(
        Duration::from_secs(15),
        client::connect(config, (params.host, params.port), handler),
    )
    .await??;

    let mut auth_success = false;

    if let Some(key_path) = &params.private_key_path {
        if let Ok(key) = keys::load_secret_key(key_path, params.private_key_passphrase.as_deref()) {
            let key_with_hash = keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
            let auth = tokio::time::timeout(
                Duration::from_secs(15),
                handle.authenticate_publickey(params.user.clone(), key_with_hash),
            )
            .await??;

            if auth.success() {
                auth_success = true;
            }
        }
    }

    if !auth_success {
        if let Some(password) = params.password {
            let auth = tokio::time::timeout(
                Duration::from_secs(15),
                handle.authenticate_password(params.user.clone(), password),
            )
            .await??;

            if auth.success() {
                auth_success = true;
            }
        }
    }

    if !auth_success {
        let mut ki_response = tokio::time::timeout(
            Duration::from_secs(15),
            handle.authenticate_keyboard_interactive_start(params.user.clone(), None),
        )
        .await??;

        loop {
            match ki_response {
                russh::client::KeyboardInteractiveAuthResponse::Success => {
                    auth_success = true;
                    break;
                }
                russh::client::KeyboardInteractiveAuthResponse::Failure { .. } => {
                    break;
                }
                russh::client::KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    let response = if prompts.is_empty() {
                        vec![]
                    } else {
                        let (resp_tx, resp_rx) = oneshot::channel();
                        if tx
                            .send(SshEvent::KeyboardInteractiveRequest {
                                name,
                                instruction: instructions,
                                prompts,
                                resp_tx,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                        match resp_rx.await {
                            Ok(res) => res,
                            Err(_) => break,
                        }
                    };

                    ki_response = tokio::time::timeout(
                        Duration::from_secs(30),
                        handle.authenticate_keyboard_interactive_respond(response),
                    )
                    .await??;
                }
            }
        }
    }

    if !auth_success {
        anyhow::bail!(
            "Аутентификация не удалась. Проверьте ключ, пароль или требования сервера (например, 2FA)."
        );
    }

    let _ = tx.send(SshEvent::Connected).await;

    let mut channel = handle.channel_open_session().await?;

    channel
        .request_pty(true, "xterm-256color", params.columns, params.lines, 0, 0, &[])
        .await?;
    channel.request_shell(true).await?;

    loop {
        tokio::select! {
            _ = tx.closed() => break,
            msg = channel.wait() => {
                let Some(msg) = msg else { break };
                match msg {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        if tx.send(SshEvent::Output(data)).await.is_err() {
                            break;
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status } => {
                        let _ = tx.send(SshEvent::ExitStatus(exit_status)).await;
                    }
                    ChannelMsg::ExitSignal {
                        signal_name,
                        error_message,
                        ..
                    } => {
                        let _ = tx
                            .send(SshEvent::ExitSignal {
                                signal: format!("{:?}", signal_name),
                                message: error_message,
                            })
                            .await;
                    }
                    ChannelMsg::Close | ChannelMsg::Eof => break,
                    _ => {}
                }
            }
            input = stdin_rx.recv() => {
                match input {
                    Some(SshInput::Data(bytes)) => {
                        if let Err(err) = channel.data_bytes(bytes).await {
                            log::warn!("Не удалось отправить данные на сервер: {}", err);
                        }
                    }
                    Some(SshInput::Resize { cols, lines }) => {
                        if let Err(err) = channel.window_change(cols as u32, lines as u32, 0, 0).await {
                            log::warn!("Не удалось сделать резайз терминала: {}", err);
                        }
                    }
                    None => break,
                }
            }
        }
    }

    let _ = tx.send(SshEvent::Close).await;

    Ok(())
}

pub fn spawn_session(
    params: SshParams,
    tx: mpsc::Sender<SshEvent>,
) -> (tokio::task::JoinHandle<()>, mpsc::UnboundedSender<SshInput>) {
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        if let Err(err) = run_ssh(params, tx.clone(), &mut stdin_rx).await {
            let _ = tx.send(SshEvent::Error(format!("{err:#}"))).await;
        }
    });
    (task, stdin_tx)
}
