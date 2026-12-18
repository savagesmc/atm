use std::path::Path;

use atm::transport::ssh_detect::{parse_active_ssh_targets, DetectedSshHost};

#[test]
fn parses_plain_user_and_flag_rich_ssh_invocations() {
    let ps = r#"
  101   1 ssh devbox
  102   1 ssh user@10.0.0.5
  103   1 /usr/bin/ssh -p 2222 -i ~/.ssh/key -l admin prod-1
  104   1 /opt/homebrew/bin/ssh -At -J bastion -o ForwardAgent=yes -L 8080:localhost:80 gpu-node
  105   1 ssh -p2200 -lubuntu -- staging.internal tmux attach -t main
"#;

    let detected = parse_active_ssh_targets(ps, &[], Path::new("/tmp/atm-ssh-501"));

    assert_eq!(
        detected,
        vec![
            DetectedSshHost {
                target: "devbox".to_string(),
                display_name: "devbox".to_string(),
            },
            DetectedSshHost {
                target: "user@10.0.0.5".to_string(),
                display_name: "10.0.0.5".to_string(),
            },
            DetectedSshHost {
                target: "admin@prod-1".to_string(),
                display_name: "prod-1".to_string(),
            },
            DetectedSshHost {
                target: "gpu-node".to_string(),
                display_name: "gpu-node".to_string(),
            },
            DetectedSshHost {
                target: "ubuntu@staging.internal".to_string(),
                display_name: "staging.internal".to_string(),
            },
        ]
    );
}

#[test]
fn skips_tunnels_proxy_control_mux_own_processes_and_non_interactive_commands() {
    let ps = r#"
  200   1 ssh -N -L 5432:localhost:5432 db-tunnel
  201   1 ssh -fN -D 1080 socks-proxy
  202   1 ssh -W %h:%p bastion-stdio
  203   1 ssh -O check devbox-control
  204   1 ssh -Q cipher
  205   1 ssh -o ControlMaster=yes -o ControlPath=/tmp/user-cm/%C mux-master
  206   1 ssh: /tmp/atm-ssh-501/deadbeef [mux]
  207   1 ssh -T -o BatchMode=yes -o ControlPath=/tmp/atm-ssh-501/%C -- managed-box sh -s
  208   1 ssh -T -o ControlPath=/custom/atm-ctrl/%C custom-ctrl-box sh -s
  209   1 ssh git@git.internal git-upload-pack '/org/repo.git'
  210   1 ssh git@git.internal "git-receive-pack '/org/repo.git'"
  211   1 ssh deploy@web-1 rsync --server -vlogDtpre.iLsfxCIvu . /srv/www
  212   1 ssh deploy@web-2 /usr/bin/scp -t /tmp/release.tar.gz
  213   1 ssh deploy@web-3 sftp
  214   1 ssh -s deploy@web-4 sftp
  215   1 /usr/sbin/sshd -D
  216   1 ssh-agent -l
  217   1 ssh real-host
"#;

    let detected = parse_active_ssh_targets(ps, &[], Path::new("/custom/atm-ctrl"));

    assert_eq!(
        detected,
        vec![DetectedSshHost {
            target: "real-host".to_string(),
            display_name: "real-host".to_string(),
        }]
    );
}

#[test]
fn filters_ignored_hosts_case_insensitively_for_raw_target_and_host_part() {
    let ps = r#"
  301   1 ssh github.com
  302   1 ssh git@GitHub.com
  303   1 ssh deploy@gitlab.com
  304   1 ssh root@bastion.corp
  305   1 ssh alice@bastion.corp
  306   1 ssh devbox
"#;

    let ignore = vec![
        "github.com".to_string(),
        "gitlab.com".to_string(),
        "root@bastion.corp".to_string(),
    ];

    let detected = parse_active_ssh_targets(ps, &ignore, Path::new("/tmp/atm-ssh-501"));

    assert_eq!(
        detected,
        vec![
            DetectedSshHost {
                target: "alice@bastion.corp".to_string(),
                display_name: "bastion.corp".to_string(),
            },
            DetectedSshHost {
                target: "devbox".to_string(),
                display_name: "devbox".to_string(),
            },
        ]
    );
}

#[test]
fn deduplicates_targets_preserving_order_and_disambiguates_display_names() {
    let ps = r#"
  401   1 ssh devbox
  402   1 ssh -A devbox tmux attach
  403   1 ssh alice@shared-host
  404   1 ssh -l alice shared-host
  405   1 ssh bob@shared-host
  406   1 ssh DEVBOX
"#;

    let detected = parse_active_ssh_targets(ps, &[], Path::new("/tmp/atm-ssh-501"));

    assert_eq!(
        detected,
        vec![
            DetectedSshHost {
                target: "devbox".to_string(),
                display_name: "devbox".to_string(),
            },
            DetectedSshHost {
                target: "alice@shared-host".to_string(),
                display_name: "shared-host".to_string(),
            },
            DetectedSshHost {
                target: "bob@shared-host".to_string(),
                display_name: "bob@shared-host".to_string(),
            },
        ]
    );
}

#[test]
fn does_not_overwrite_explicit_user_in_target_with_dash_l() {
    let ps = "501 1 ssh -l fallback_user explicit@target-box\n";

    let detected = parse_active_ssh_targets(ps, &[], Path::new("/tmp/atm-ssh-501"));

    assert_eq!(
        detected,
        vec![DetectedSshHost {
            target: "explicit@target-box".to_string(),
            display_name: "target-box".to_string(),
        }]
    );
}
