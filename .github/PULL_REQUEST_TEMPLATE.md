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
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `N3K0_REQUIRE_ORT=1 cargo test --locked --workspace`
- [ ] Tested live audio (specify Linux PipeWire / Windows WASAPI / CLAP if applicable)
