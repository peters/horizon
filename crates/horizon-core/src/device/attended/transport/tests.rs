use super::*;

#[test]
fn direct_destination_only_no_shell_arguments_or_forwarding() {
    let destination = SshConnection {
        host: "desktop.example".into(),
        user: Some("viewer".into()),
        port: Some(2222),
        ..Default::default()
    };
    for control in [true, false] {
        let command = ssh_command(&destination, control).expect("direct connection");
        assert_eq!(command.get_program(), "ssh");
        let args: Vec<_> = command.get_args().map(|arg| arg.to_str().expect("ASCII")).collect();
        for required in [
            "-T",
            "none",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "2222",
        ] {
            assert!(args.contains(&required));
        }
        assert!(!args.contains(&"-W"));
        assert_eq!(args[args.len() - 2], "viewer@desktop.example");
        let expected = if control {
            r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --direct --control"#
        } else {
            r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --direct"#
        };
        assert_eq!(args.last(), Some(&expected));
    }
    for bad in [
        SshConnection {
            host: "-oHostKeyAlias=other".into(),
            ..destination.clone()
        },
        SshConnection {
            user: Some("viewer@other".into()),
            ..destination.clone()
        },
        SshConnection {
            port: Some(0),
            ..destination.clone()
        },
        SshConnection {
            remote_command: Some("unexpected".into()),
            ..destination.clone()
        },
        SshConnection {
            identity_file: Some("key".into()),
            ..destination.clone()
        },
        SshConnection {
            proxy_jump: Some("other".into()),
            ..destination.clone()
        },
        SshConnection {
            extra_args: vec!["-L".into()],
            ..destination
        },
    ] {
        assert!(matches!(ssh_command(&bad, true), Err(Failure::Destination)));
    }
}
