# Orbit Desktop product vision

Give someone on an ordinary Windows, Linux or Mac computer a desktop that feels like theirs. They can organize windows, keep notes beside a checklist and return to the same work without setting up a virtual machine.

## What someone can do today

As of [a713abb](https://github.com/MHughesDev/mac/commit/a713abb), the local browser supports Notes, Tasks, Timer, Settings and About. Each workspace stores its own data in one browser origin. Desktop has a single active tool panel, a dock and desktop styles inspired by macOS 15 and 26. The Python host helper locates Xcode on a real Mac. There is no native Mac app loader.

Everything below describes intended work. The [roadmap](ROADMAP.md) defines when a claim can become a release promise.

## The everyday experience

1. Open straight into the last workspace without an account, payment, compiler or onboarding survey. Offer a useful default on first use. Keep setup and diagnostics behind deliberate actions.
2. Write a shopping list while reading another note. Move, resize, minimize and restore either window by mouse or keyboard. Reopen the desktop with both documents intact.
3. Create a second workspace, choose its appearance and switch back. Preserve names, open tools, drafts and preferences independently. Make recovery possible after storage fails.
4. Optionally grant an assistant temporary access to one workspace. Display who is acting. A visible human takeover always wins.

## Long horizon

- Deliver a cohesive personal environment with accessible system controls, files, search, offline tools, import/export and an opt-in app SDK. Keep basic use independent of developer tooling and commercial products.
- Research running unchanged Mac applications on ordinary x64 Windows and Linux computers without firmware virtualization. Start with a small owned program. Consider bootable hardware only after the portable runtime proves useful.
- Keep one current interface across generations. Allow deliberate historical styles. Preserve users’ existing selections and distinguish unsupported, unavailable and untested behavior.
- Use original branding, art, sounds and implementation. Reproduce useful interaction patterns with independently designed controls. Respect software licenses and keep third-party service access optional.

## Release scorecard

For each candidate record first usable screen time, successful draft recovery, keyboard-only task completion, UI regressions and tested platform combinations. Use opt-in test sessions and synthetic data. No background analytics by default. Every advertised workflow needs a repeatable demonstration and documented limits.
