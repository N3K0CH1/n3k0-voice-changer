## Summary

<!-- Describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix
- [ ] DSP / audio engine improvement
- [ ] UI / UX / theme change
- [ ] Packaging / CI / documentation

## Verification

- [ ] `gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party voicechanger_engine.c`
- [ ] `gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party -I . src/n3k0_engine_api.c`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] `cargo test --locked`
- [ ] `python tests/offline_test.py`
- [ ] `python tests/adaptation_test.py`
- [ ] `python tests/integration_test.py`
- [ ] Tested live audio (specify Linux PipeWire / Windows WASAPI / CLAP if applicable)
