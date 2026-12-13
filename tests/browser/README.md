# Desktop release gate

Run from the checkout root after the prerequisites in [Testing](../../TESTING.md).

```sh
python orbit/build.py
python smoke.py
cp LICENSE dist/LICENSE
if test -f NOTICE; then cp NOTICE dist/NOTICE; fi
python tests/browser/release.py
```

The release harness checks the distribution after legal files have been added and before upload. Files must be nonempty, regular, and explicitly listed. Optional layers are expected only when corresponding source files exist. Review the allowlist alongside any new shared asset. Run with a fresh build directory, as stale assets fail validation.

The browser matrix fixes UTC time and locale, exercises Tab, Enter, Escape and focus return, and checks dock controls at 1280×720, 1440×900 and 360×760. A 640×360 viewport models the space available at 200% zoom with vertical scrolling allowed. This does not replace manual zoom, screen reader and visual inspection. Negative tests remove a control in a temporary page and add a synthetic private file in a temporary copy. They never edit shipped files.
