# Orbit Desktop product vision

Give someone on an ordinary Windows, Linux or Mac computer a desktop that feels like theirs. They can organize windows, keep notes beside a checklist and return to the same work without setting up a virtual machine.

## What someone can do today

The [shared desktop at 38eb6a3](https://github.com/MHughesDev/mac/commit/38eb6a3) runs in a browser. Open Notes beside Tasks, arrange windows with the mouse or keyboard, save a draft and return to it after reloading. Each workspace has its own appearance, timer and local documents. Export a single workspace in Settings. The mobile repository chooses when to adopt a new shell revision.

| Work | Verified result | Remaining boundary |
| --- | --- | --- |
| [#2](https://github.com/MHughesDev/mac/pull/15) · Client layers | Trusted optional assets and a versioned navigation API | No arbitrary add-ons |
| [#3](https://github.com/MHughesDev/mac/pull/16) · Storage | IndexedDB migration, stale-tab checks and [restart and rollback evidence](https://github.com/MHughesDev/mac/issues/3#issuecomment-7682636963) | Browser data stays tied to its origin |
| [#4](https://github.com/MHughesDev/mac/pull/21) · Windows | Side-by-side tools, focus return, saved bounds and narrow views | One window per built-in tool |
| [#5](https://github.com/MHughesDev/mac/pull/20) · Personal tools | Searchable notes, task drafts, text export and undo | Undo history ends on refresh |
| [#6](https://github.com/MHughesDev/mac/pull/18) · Visual system | Shared tokens, contrast, reduced motion and [200% dock checks](https://github.com/MHughesDev/mac/issues/6#issuecomment-7682637228) | Screen reader and broader browser checks remain |
| [#7](https://github.com/MHughesDev/mac/pull/17) · Release checks | [Packaged browser checks](https://github.com/MHughesDev/mac/actions/runs/49178200252) reject missing controls and stray files | Deployment requires a separate release decision |
| [#8](https://github.com/MHughesDev/mac/pull/19) · Client contract and [backups](https://github.com/MHughesDev/mac/pull/24) | Desktop and mobile fixtures verify independent data and fresh IDs on import | See the [reviewed mobile pin](https://github.com/MHughesDev/ios/pull/27) for the exact candidate and check status |
| [#9](https://github.com/MHughesDev/mac/pull/22) · Local control | [Two temporary Tasks workspaces](CONTROL.md#optional-tasks-demonstration) exercise grants, expiry, pause and human takeover | Add-task input only. No external agent connection or production admission |
| [#10](https://github.com/MHughesDev/mac/issues/10) · Application research | Windows x64 reproduced [two owned routines](COMPATIBILITY.md#raster-result-and-interactive-gate), including a 16 × 16 raster | No application entry point, GUI or third-party execution |

The [roadmap](ROADMAP.md) defines the remaining evidence gates. The scenarios below describe the intended experience.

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
