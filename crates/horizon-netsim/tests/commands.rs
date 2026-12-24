//! The program answers commands on its standard input.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn each_command_has_one_answer_and_the_end_of_input_stops_nothing() {
    let target = TcpListener::bind("127.0.0.1:0").expect("bind target");
    let target_addr = target.local_addr().expect("target addr").to_string();
    let mut program = Running(
        Command::new(env!("CARGO_BIN_EXE_horizon-netsim"))
            .args(["--listen", "127.0.0.1:0", "--target", &target_addr])
            .args(["--profile", "clean", "--stats-secs", "0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the program"),
    );
    let mut input = program.0.stdin.take().expect("stdin");
    let mut output = BufReader::new(program.0.stdout.take().expect("stdout")).lines();
    let mut next_line = || output.next().expect("a line").expect("text");
    let first = next_line();
    let listen_addr = first
        .strip_prefix("horizon-netsim: listening on ")
        .and_then(|rest| rest.split(' ').next())
        .expect("the listen address")
        .to_owned();

    for (command, answer) in [
        ("freeze", "ok freeze"),
        ("unfreeze", "ok unfreeze"),
        ("strand", "ok strand"),
        ("sever", "ok sever"),
        ("profile weak-cell", "ok profile weak-cell"),
        ("profile clean", "ok profile clean"),
        (
            "\nstats",
            "ok stats conns=0 bytes=0 (up=0 down=0) stalls=0 (up=0 down=0) gaps=0 live=0 stranded=0 frozen=false model=2",
        ),
    ] {
        writeln!(input, "{command}").expect("send a command");
        assert_eq!(next_line(), answer);
    }
    writeln!(input, "melt").expect("send a command");
    assert!(next_line().starts_with("error unknown command 'melt'"));
    drop(input);

    let mut client = TcpStream::connect(&listen_addr).expect("connect");
    let (mut server, _) = target.accept().expect("accept");
    server.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    client.write_all(b"alive").expect("send");
    let mut received = [0u8; 5];
    server.read_exact(&mut received).expect("receive");
    assert_eq!(&received, b"alive");
}
