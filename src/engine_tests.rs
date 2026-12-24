use crate::{
    engine::{Engine, Options},
    profile::parse,
    Action, App,
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
const TIMEOUT: Duration = Duration::from_secs(4);

fn options(port: u16) -> Options {
    Options {
        index: 0,
        node: "选中节点".into(),
        mode: "global".into(),
        scope: "local".into(),
        port,
    }
}

#[test]
fn occupied_port_fails_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let busy = TcpListener::bind((LOCAL, 0)).unwrap();
    let profile =
        parse("proxies: [{name: 选中节点, type: socks5, server: 127.0.0.1, port: 1080}]").unwrap();
    let result = Engine::start(
        dir.path(),
        &dir.path().join("missing-core"),
        &profile,
        options(busy.local_addr().unwrap().port()),
    );
    assert!(matches!(result, Err(reason) if reason.contains("占用")));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

// The mock answers the HTTP request itself. It never opens an outbound connection.
fn answer_socks(listener: &TcpListener, target_port: u16) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut greeting = [0; 2];
    stream.read_exact(&mut greeting)?;
    assert_eq!(greeting[0], 5);
    let mut methods = vec![0; greeting[1] as usize];
    stream.read_exact(&mut methods)?;
    assert!(methods.contains(&0));
    stream.write_all(&[5, 0])?;

    let mut connect = [0; 10];
    stream.read_exact(&mut connect)?;
    assert_eq!(&connect[..8], &[5, 1, 0, 1, 127, 0, 0, 1]);
    assert_eq!(&connect[8..], &target_port.to_be_bytes());
    stream.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])?;
    let mut headers = BufReader::new(&stream).take(8192).lines();
    assert_eq!(headers.next().unwrap()?, "GET /proof HTTP/1.1");
    assert!(headers.any(|line| line.is_ok_and(|l| l.is_empty())));
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nselected")
}

#[test]
#[ignore = "requires Mihomo"]
fn http_uses_selected_socks_node_and_disconnect_cleans_up() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;
    let mut app = App::open(dir.path().to_owned())?;
    let decoy = TcpListener::bind((LOCAL, 0))?;
    let selected = TcpListener::bind((LOCAL, 0))?;
    let origin = TcpListener::bind((LOCAL, 0))?;
    let target = origin.local_addr()?;
    let value = format!(
        "proxies:
  - {{name: 备用节点, type: socks5, server: 127.0.0.1, port: {}}}
  - {{name: 选中节点, type: socks5, server: 127.0.0.1, port: {}}}
  - {{name: 私密节点, type: http, server: localhost, port: 1080, password: example-password}}",
        decoy.local_addr()?.port(),
        selected.local_addr()?.port()
    );
    let imported = app.apply(serde_json::from_value(serde_json::json!({
        "kind": "import", "title": "测试配置", "source": "text", "value": value, "save": false,
    }))?)?;
    assert!(!serde_json::to_string(&imported)?.contains("example-password"));
    assert_eq!(imported.entries[0]["names"][1], "选中节点");
    let address = TcpListener::bind((LOCAL, 0))?.local_addr()?;
    let started = app.apply(Action::Start {
        options: options(address.port()),
    })?;
    assert!(started.connection.is_some() && started.stats.is_some());
    assert!(app.apply(Action::Delete { index: 0 }).is_err());
    let mut client = TcpStream::connect_timeout(&address, TIMEOUT)?;
    client.set_read_timeout(Some(TIMEOUT))?;
    client.set_write_timeout(Some(TIMEOUT))?;
    write!(
        client,
        "GET http://{target}/proof HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n"
    )?;
    answer_socks(&selected, target.port())?;
    let mut response = String::new();
    client.take(8192).read_to_string(&mut response)?;
    assert!(response.starts_with("HTTP/1.1 200 ") && response.ends_with("\r\n\r\nselected"));
    for unused in [decoy, origin] {
        unused.set_nonblocking(true)?;
        assert_eq!(
            unused.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
    assert!(app.apply(Action::Stop)?.connection.is_none());
    assert!(app.apply(Action::Delete { index: 0 })?.entries.is_empty());
    assert!(TcpStream::connect_timeout(&address, TIMEOUT).is_err());
    assert_eq!(dir.path().read_dir()?.count(), 0);
    Ok(())
}

#[test]
#[ignore = "requires Mihomo"]
fn closing_parent_pipe_before_ready_reaps_core_and_private_files(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let core = crate::engine::find_core().ok_or("找不到 Mihomo")?;
    let address = TcpListener::bind((LOCAL, 0))?.local_addr()?;
    let config = serde_json::json!({
        "mixed-port": address.port(), "allow-lan": false, "bind-address": "127.0.0.1",
        "mode": "rule", "rules": ["MATCH,DIRECT"], "tun": {"enable": false}
    });
    let mut monitor = crate::supervisor::launch(dir.path(), &core, &config, false)?;
    let deadline = Instant::now() + TIMEOUT;
    while TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err() {
        assert!(monitor.try_wait()?.is_none() && Instant::now() < deadline);
        thread::sleep(Duration::from_millis(30));
    }
    assert!(dir.path().read_dir()?.next().is_some());
    // A UI process dying closes its end of the pipe without calling Engine::drop.
    drop(monitor.stdin.take());
    assert!(monitor.wait()?.success());
    assert!(TcpStream::connect_timeout(&address, TIMEOUT).is_err());
    assert_eq!(dir.path().read_dir()?.count(), 0);
    Ok(())
}
