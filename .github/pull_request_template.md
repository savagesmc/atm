## Summary

- Describe what changed and why.

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-targets --all-features --locked -- -D warnings`
- [ ] `cargo test --all-targets --locked`
- [ ] `python3 -m py_compile src/agents/probes/*.py`

## Safety Checklist

- [ ] No `Ctrl+h`, `Ctrl+j`, `Ctrl+k`, or `Ctrl+l` keybindings added
- [ ] All tmux interactions remain non-destructive (no `attach-session`, `resize-window`, `join-pane`, or `link-window`)
- [ ] No personal hostnames, usernames, emails, secrets, or private repo names included
