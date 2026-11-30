//! A hub behind TLS whose certificate comes from a CA the machine trusts and no public store
//! holds: the worker's connection to the hub takes the machine's certificate store as well as
//! the public roots. `SSL_CERT_FILE` stands in for that store (rustls-native-certs reads it on
//! every platform); it is set for the whole process, so this file holds this one test.

mod common;

use std::net::SocketAddr;

use common::*;
use hqc_worker::adapter::fake::FakeAdapters;
use hqc_worker::connection::Status;

/// TLS with the test CA's certificate in front of `hub`: each connection is passed on to it.
async fn tls_front(hub: SocketAddr) -> SocketAddr {
    let tls = own_ca_acceptor();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(mut s) = tls.accept(s).await else {
                    return;
                };
                let mut up = tokio::net::TcpStream::connect(hub).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn a_hub_with_a_certificate_of_a_ca_the_machine_trusts_is_reached() {
    std::env::set_var("SSL_CERT_FILE", own_ca_file());
    let mut hub = FakeHub::start().await;
    let front = tls_front(hub.addr).await;
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut w = start_worker(&env, &format!("https://{front}"), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, Status::Connected { .. }))
        .await;
    w.stop().await;
}
