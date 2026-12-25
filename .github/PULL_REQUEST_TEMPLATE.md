## Summary

<!-- Describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix
- [ ] DSP / audio engine improvement
- [ ] UI / UX / theme change
- [ ] Packaging / CI / documentation

## Verification

- [ ] `source scripts/c_sources.env && for tu in $N3K0_DSP_CORE_SRCS $N3K0_NEURAL_SRCS $N3K0_LINUX_SRCS $N3K0_SESSION_SRCS $N3K0_API_SRCS $N3K0_CLI_SRCS; do gcc -fsyntax-only -std=gnu11 -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -I. -isystem third_party "$tu"; done`
- [ ] `source scripts/c_sources.env && for tu in $N3K0_CLAP_LIB_SRCS $N3K0_CLAP_PLUGIN_SRCS; do gcc -fsyntax-only -std=gnu11 -O3 -fPIC -fvisibility=hidden -DN3K0_DSP_PURE_ONLY=1 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -I. -isystem third_party "$tu"; done`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `N3K0_REQUIRE_ORT=1 N3K0_REQUIRE_ENGINE=1 cargo test --locked --workspace`
- [ ] Tested live audio (specify Linux PipeWire / Windows WASAPI / CLAP if applicable)
