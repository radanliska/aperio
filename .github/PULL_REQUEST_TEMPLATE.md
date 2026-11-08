## What changes and why

<!-- A few sentences. Link the issue if there is one. -->

## Checklist

- [ ] I have read [CONTRIBUTING.md](../CONTRIBUTING.md) and I agree to the [CLA](../CLA.md) (first pull request: add the sentence from the CLA as a comment).
- [ ] `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --workspace` pass.
- [ ] `npm --prefix web run check` (0 warnings) and `npm --prefix web test` pass.
- [ ] I added or updated tests for the new behavior.
- [ ] I updated the documentation (`docs/`, `README.md`) where behavior changed.
- [ ] No passwords, tokens, cookies, host names, or other secrets are in the change, the tests, or the logs.
- [ ] If the data path changed, I measured latency and memory on the 50k/200 mock and put the numbers below.
