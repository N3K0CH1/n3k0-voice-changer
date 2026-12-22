## Summary

<!-- Describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix
- [ ] DSP / audio engine improvement
- [ ] UI / UX / theme change
- [ ] Packaging / CI / documentation

## Verification

- [ ] `gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party voicechanger_engine.c`
- [ ] `tests/offline_test.py`
- [ ] `tests/adaptation_test.py`
- [ ] `QT_QPA_PLATFORM=offscreen python tests/unit_test.py`
- [ ] Tested live audio (specify Linux PipeWire / Windows WASAPI / CLAP if applicable)
