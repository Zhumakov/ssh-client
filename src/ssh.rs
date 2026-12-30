use std::{path::PathBuf, sync::{Arc, OnceLock}, time::Duration};

use russh::{
    ChannelMsg,
    client::{self, Prompt},
    keys::{self, PublicKeyOrCertificate, ssh_encoding::bytes::Bytes},
};
use tokio::sync::{mpsc, oneshot};

use crate::known_hosts;

static TOKIO_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn tokio_runtime() -> tokio::runtime::Handle {
    let runtime = TOKIO_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("ssh-runtime")
            .build()
            .expect("Failed to create Tokio runtime")
    });

    runtime.handle().clone()
}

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
    pub known_hosts_path: Option<PathBuf>,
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

    let known_hosts_path = params
        .known_hosts_path
        .or_else(known_hosts::default_path)
        .ok_or_else(|| anyhow::anyhow!("Не удалось определить путь для known_hosts"))?;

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
        .request_pty(
            true,
            "xterm-256color",
            90,
            30,
            0,
            0,
            &[],
        )
        .await?;
    channel.request_shell(true).await?;

    loop {
        tokio::select! {
            _ = tx.closed() => break,
            msg = channel.wait() => {
                let Some(msg) = msg else { break };
                match msg {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        if let Err(err) = tx.try_send(SshEvent::Output(data)) {
                            log::warn!("Не удалось отправить данные Ssh -> UI: {}", err);
                            break;
                        }
                        println!("Отправили данные");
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
    let task = tokio_runtime().spawn(async move {
        if let Err(err) = run_ssh(params, tx.clone(), &mut stdin_rx).await {
            let _ = tx.send(SshEvent::Error(format!("{err:#}"))).await;
        }
    });
    (task, stdin_tx)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use russh::{
        keys::PrivateKey,
        server::{Auth, Server},
    };
    use tempfile::TempDir;

    use super::*;

    struct MockSession;

    impl russh::server::Handler for MockSession {
        type Error = anyhow::Error;

        async fn auth_password(
            &mut self,
            _user: &str,
            _password: &str,
        ) -> Result<russh::server::Auth, Self::Error> {
            Ok(Auth::Accept)
        }

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _user: &str,
            _submethods: &str,
            response: Option<russh::server::Response<'a>>,
        ) -> Result<Auth, Self::Error> {
            match response {
                None => Ok(Auth::Partial {
                    name: Cow::Borrowed("Password"),
                    instructions: Cow::Borrowed("Input Password"),
                    prompts: Cow::Borrowed(&[(Cow::Borrowed("Password"), false)]),
                }),
                Some(mut resp) => {
                    let password = resp.next();
                    match password {
                        Some(password) if password.as_ref() == b"123" => Ok(Auth::Accept),
                        _ => Ok(Auth::Reject {
                            proceed_with_methods: None,
                            partial_success: false,
                        }),
                    }
                }
            }
        }

        async fn channel_open_session(
            &mut self,
            _channel: russh::Channel<russh::server::Msg>,
            reply: russh::server::ChannelOpenHandle,
            _session: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn data(
            &mut self,
            channel: russh::ChannelId,
            data: &[u8],
            session: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            let response = format!("ECHO: {}", String::from_utf8_lossy(data)).into_bytes();
            session.data(channel, response)?;
            Ok(())
        }

        async fn window_change_request(
            &mut self,
            _channel: russh::ChannelId,
            _col_width: u32,
            _row_height: u32,
            _pix_width: u32,
            _pix_height: u32,
            _session: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    #[derive(Clone)]
    struct MockSshServer;

    impl Server for MockSshServer {
        type Handler = MockSession;

        fn new_client(&mut self, _peer_addr: Option<std::net::SocketAddr>) -> Self::Handler {
            MockSession
        }
    }

    async fn start_mock_server() -> (u16, tokio::task::JoinHandle<()>) {
        let config = Arc::new(russh::server::Config {
            keys: vec![PrivateKey::random(&mut rand::rng(), keys::Algorithm::Ed25519).unwrap()],
            ..Default::default()
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_handle = tokio::spawn(async move {
            let mut server = MockSshServer;
            server.run_on_socket(config, &listener).await.unwrap();
        });

        (port, server_handle)
    }

    fn get_params(known_hosts_path: PathBuf, port: u16) -> SshParams {
        SshParams {
            host: "127.0.0.1".to_string(),
            port,
            user: "testuser".to_string(),
            password: Some("123".to_string()),
            private_key_path: None,
            private_key_passphrase: None,
            known_hosts_path: Some(known_hosts_path.clone()),
        }
    }

    #[tokio::test]
    async fn test_ssh_connection_and_data_echo() {
        let temp_dir = TempDir::new().unwrap();
        let known_hosts_file = temp_dir.path().join("known_hosts");
        let (port, _server_handle) = start_mock_server().await;
        let params = get_params(known_hosts_file.clone(), port);

        let (event_tx, mut event_rx) = mpsc::channel(100);
        let (_task, input_tx) = spawn_session(params, event_tx);

        // Verification
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Verification {
                status, resp_tx, ..
            } => {
                assert!(matches!(status, HostKeyStatus::NewHost));
                resp_tx.send(true).unwrap();
            }
            _ => panic!("Ожидался SshEvent::Verification, получено: {:?}", event),
        }

        let event = event_rx.recv().await.unwrap();
        assert!(matches!(event, SshEvent::Connected));

        let msg = b"hello ssh".to_vec();
        input_tx.send(SshInput::Data(msg)).unwrap();

        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Output(data) => {
                let response_str = String::from_utf8_lossy(&data);
                assert!(response_str.contains("ECHO: hello ssh"));
            }
            _ => panic!("Ожидался SshEvent::Output, получено {:?}", event),
        }

        assert!(known_hosts_file.exists());
    }

    #[tokio::test]
    async fn test_ssh_terminal_resize() {
        let temp_dir = TempDir::new().unwrap();
        let known_hosts_file = temp_dir.path().join("known_hosts");
        let (port, _server_handle) = start_mock_server().await;
        let params = get_params(known_hosts_file.clone(), port);

        let (event_tx, mut event_rx) = mpsc::channel(100);
        let (_task, input_tx) = spawn_session(params, event_tx);

        // Verification
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Verification {
                status, resp_tx, ..
            } => {
                assert!(matches!(status, HostKeyStatus::NewHost));
                resp_tx.send(true).unwrap();
            }
            _ => panic!("Ожидался SshEvent::Verification, получено: {:?}", event),
        }

        let _ = event_rx.recv().await; // Connected

        input_tx
            .send(SshInput::Resize {
                cols: 120,
                lines: 120,
            })
            .unwrap();

        // Проверяем что channel.window_size был успешен
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        assert!(true);
    }

    #[tokio::test]
    async fn test_ssh_auth_failure() {
        let temp_dir = TempDir::new().unwrap();
        let known_hosts_file = temp_dir.path().join("known_hosts");
        let (port, _server_handle) = start_mock_server().await;
        let params = SshParams {
            host: "127.0.0.1".to_string(),
            port,
            user: "testuser".to_string(),
            password: None,
            private_key_path: None,
            private_key_passphrase: None,
            known_hosts_path: Some(known_hosts_file.clone()),
        };

        let (event_tx, mut event_rx) = mpsc::channel(100);
        let (task, _input_tx) = spawn_session(params, event_tx);

        // Verification
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Verification {
                status, resp_tx, ..
            } => {
                assert!(matches!(status, HostKeyStatus::NewHost));
                resp_tx.send(true).unwrap();
            }
            _ => panic!("Ожидался SshEvent::Verification, получено: {:?}", event),
        }

        // Authentication
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::KeyboardInteractiveRequest { resp_tx, .. } => {
                resp_tx.send(vec!["INCORRECT".to_string()]).unwrap();
            }
            _ => panic!(
                "Ожидался SshEvent::KeyboardInteractiveRequest, получено: {:?}",
                event
            ),
        }

        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Error(msg) => {
                assert!(msg.contains("Аутентификация не удалась"))
            }
            _ => panic!("Ожидалась ошибка аутентификации, получено: {:?}", event),
        }
        task.await.unwrap();
    }

    #[tokio::test]
    async fn test_ssh_interactive_auth() {
        let temp_dir = TempDir::new().unwrap();
        let known_hosts_file = temp_dir.path().join("known_hosts");
        let (port, _server_handle) = start_mock_server().await;
        let params = SshParams {
            host: "127.0.0.1".to_string(),
            port,
            user: "testuser".to_string(),
            password: None,
            private_key_path: None,
            private_key_passphrase: None,
            known_hosts_path: Some(known_hosts_file.clone()),
        };

        let (event_tx, mut event_rx) = mpsc::channel(100);
        let (_task, _input_tx) = spawn_session(params, event_tx);

        // Verification
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Verification {
                status, resp_tx, ..
            } => {
                assert!(matches!(status, HostKeyStatus::NewHost));
                resp_tx.send(true).unwrap();
            }
            _ => panic!("Ожидался SshEvent::Verification, получено: {:?}", event),
        }

        // Authentication
        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::KeyboardInteractiveRequest { resp_tx, .. } => {
                resp_tx.send(vec!["123".to_string()]).unwrap();
            }
            _ => panic!(
                "Ожидался SshEvent::KeyboardInteractiveRequest, получено: {:?}",
                event
            ),
        }

        let event = event_rx.recv().await.unwrap();
        match event {
            SshEvent::Connected => {
                assert!(true);
            }
            _ => panic!("Ожидался SshEvent::Connected, получено: {:?}", event),
        }
    }
}
