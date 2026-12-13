# Orbit Desktop

A standalone, Apache-2.0 licensed browser prototype of an original desktop interface inspired by macOS 15, 26.

![Default workspace](preview.png)

## Run locally

Download the [source ZIP](https://github.com/MHughesDev/mac/archive/refs/heads/main.zip) and extract it. Open index.html in a modern browser with local storage enabled. For consistent persistence across sessions run `python -m http.server 8080 --bind 127.0.0.1` from this directory and open http://127.0.0.1:8080.

Choose **New environment**. Select a style and target version. Try Notes, Timer, Settings and About. Escape closes the current app.

Each workspace pins a revision in profiles.js. Add a new ID for behavior changes and retain existing IDs for saved workspaces. The comparison field accepts a manually entered minimum OS version. Numeric checks include patches and treat missing components as zero. Passing this check only means the target is high enough.

These are original interface studies. No Apple runtime, native app loader, hardware emulation, SDK, cloud service or DeviceLab code is included. No affiliation with Apple. Storage is per browser origin and shared across the demo. Use one tab at a time. Local notes are unencrypted and can be lost when clearing browser data. Do not enter sensitive data.

## Tests

Run `node --test test.js` for profile and version checks. Run `python smoke.py` with Playwright and Chromium installed for browser tests.

## License

Apache-2.0. See [LICENSE](LICENSE).
