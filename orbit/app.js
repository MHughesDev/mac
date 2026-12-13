(() => {
const $ = (id) => document.getElementById(id);
const env = (p, name, target) => ({
	profile: p.id,
	name,
	target: target || p.version + ".0",
	note: "",
	night: false,
	alt: false,
});
const mobile = profiles[0].family === "mobile";

document.title = mobile ? "Orbit Mobile" : "Orbit Desktop";
$("info").onclick = () => {
	$("compare-target").value = e.target;
	$("min").value = "";
	check();
	$("about").showModal();
};
const initial = {
	items: [env(profiles.at(-1), mobile ? "My phone" : "My desktop")],
	index: 0,
};
let store, state, saving = false, dirty = false, recovery;
function status(kind, message) {
  document.body.dataset.storage = kind;
  $("save-status").textContent = message;
  $("storage-banner").classList.toggle("storage-alert", kind === "error");
  $("recovery").hidden = kind !== "error";
  $("backup").hidden = !state && recovery == null;
  $("retry").hidden = !state;
}
function watchUnload(event) {
  if (dirty || saving) {
    event.preventDefault();
    event.returnValue = true;
  }
}
window.addEventListener("beforeunload",watchUnload);
$("backup").onclick = () => {
  const copy = state ? store.exportCopy(state) : recovery;
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([copy],{type:"application/json"}));
  link.download = "Orbit-recovery.json";
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),1000);
};
$("reload").onclick=()=>location.reload();
$("retry").onclick=()=>save();

// Save ordered snapshots. Collapse edits that arrive while the last transaction runs.
async function save() {
  dirty=true;
  if (saving) return;
  saving=true;
  status("saving","Saving…");
  try {
    while(dirty) {
      dirty=false;
      await store.commit(structuredClone(state));
    }
    status("saved","Saved");
  } catch (error) {
    dirty=true;
    status("error", "Changes are in memory only. " + error.message);
  } finally {
    saving=false;
  }
}
const profile = (e) => profiles.find((p) => p.id === e.profile);
const family = () => (mobile ? "iOS" : "macOS");
const label = (p) => family(p) + " " + p.version + " style · " + p.name;
let e,
	p,
	active = "";
function switchTo(i) {
	const changed = i !== state.index;
	state.index = i;
	e = state.items[i];
	p = profile(e);
	active = "";
	if(changed) save();
	$("environment").replaceChildren();
	state.items.forEach((x, n) => {
		if (profile(x).family === p.family)
			$("environment").add(new Option(x.name, n));
	});
	$("environment").value = i;
	$("details").innerHTML = "<b>" + label(p) + "</b><p>" + p.features + ".</p>";
	$("caption").textContent =
		"Target " + family(p) + " " + e.target + " · Interface preview only";
	$("compare-target").value = e.target;
	$("min").value = "";
	check();
	draw();
}
function check() {
	const target = $("compare-target").value.trim();
	const min = $("min").value.trim();
	$("check").textContent = !min
		? "Compare against " +
			family(p) +
			" " +
			target +
			". Native apps cannot run here."
		: {
				invalid: "Enter a version like 17.5.1.",
				below: "Below the app’s minimum version.",
				meets: "Meets the version minimum. App compatibility is unverified.",
			}[compare(target, min)];
}
$("compare-target").oninput = check;
$("min").oninput = check;
$("environment").onchange = (event) => switchTo(Number(event.target.value));
function resetTarget() {
	$("target").value =
		profiles.find((x) => x.id === $("profile").value).version + ".0";
	$("target").setCustomValidity("");
}
$("add").onclick = () => {
	$("profile").replaceChildren(
		...profiles
			.filter((x) => x.family === p.family)
			.map((x) => new Option(label(x), x.id)),
	);
	$("profile").value = p.id;
	resetTarget();
	$("title").value = "Workspace " + (state.items.length + 1);
	$("new").showModal();
};
$("profile").onchange = resetTarget;
$("target").oninput = () => $("target").setCustomValidity("");
$("cancel").onclick = () => $("new").close();
$("create").onsubmit = (event) => {
	event.preventDefault();
	const preset = profiles.find((x) => x.id === $("profile").value);
	const t = $("target");
	if (
		version(t.value) === null ||
		Number(t.value.split(".")[0]) !== preset.version
	) {
		t.setCustomValidity(
			"Choose a " + preset.version + ".x version for this profile.",
		);
		t.reportValidity();
		return;
	}
	state.items.push(OrbitStorage.upgradeItem(env(preset, $("title").value.trim(), t.value)));
	$("new").close();
	switchTo(state.items.length - 1);
};
const icons = {
	Tasks: [
		"#4adeba",
		"#027c86",
		"M3 6l2 2 3-4M11 6h10M3 13l2 2 3-4M11 13h10M4 20h17",
	],
	Notes: ["#ffda64", "#ff8725", "M6 3h12v18H6z M9 8h6M9 12h6M9 16h4"],
	Timer: [
		"#ff8899",
		"#e8315c",
		"M12 6a7.5 7.5 0 1 0 .01 0 M10 2h4M12 10v4l3 1",
	],
	Settings: [
		"#9eb9e7",
		"#52629c",
		"M4 6h16M4 12h16M4 18h16M8 4v4M16 10v4M10 16v4",
	],
	About: ["#7cdde5", "#0783b2", "M12 3a9 9 0 1 0 .01 0M12 11v6M12 7v.5"],
};
function icon(name) {
	const [a, b, d] = icons[name];
	return (
		'<button aria-label="' +
		name +
		'" title="' +
		name +
		'"><span class="icon" style="--tone:' +
		a +
		";--base:" +
		b +
		'"><svg viewBox="0 0 24 24"><path d="' +
		d +
		'"/></svg></span>' +
		(mobile ? name : "") +
		"</button>"
	);
}
function tick() {
	const now = new Date(),
		time = now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
	$("time").textContent = time;
	$("hero").textContent = time;
	if ($("elapsed"))
		$("elapsed").textContent =
			Math.floor(
				(e.duration || 0) + (e.start ? (Date.now() - e.start) / 1000 : 0),
			) + " s";
}
function draw() {
	const phone = mobile,
		glass = p.version >= 26;
	const root = $("device");
	root.className = [
		p.family,
		glass ? "glass" : "",
		e.night ? "night" : "",
		e.alt ? (glass ? "clear" : "dark") : "",
	].join(" ");
	root.innerHTML =
		'<div class="bar"><span>' +
		(phone ? "Orbit" : "Orbit　 " + (active || "Desktop")) +
		'</span><span id="time"></span></div><div class="clock"><div>' +
		new Date().toLocaleDateString(undefined, {
			weekday: "long",
			month: "long",
			day: "numeric",
		}) +
		'</div><span id="hero"></span></div><div class="' +
		(phone ? "apps" : "dock") +
		'">' +
		Object.keys(icons).map(icon).join("") +
		"</div>" +
		(phone ? '<button class="home" aria-label="Home"></button>' : "");
	root.querySelectorAll("button").forEach(
		(b) =>
			(b.onclick = () => {
				active = b.className === "home" ? "" : b.title;
				draw();
			}),
	);
	if (active) {
		root.querySelector(".clock").hidden = true;
		const panel = document.createElement("div");
		panel.className = "panel";
		panel.innerHTML =
			'<button class="close" aria-label="Close">×</button><h2>' +
			active +
			"</h2>";
		root.append(panel);
		panel.querySelector("button").focus();
		panel.querySelector("button").onclick = () => {
			active = "";
			draw();
		};
		function action(text, fn) {
			const b = document.createElement("button");
			b.textContent = text;
			b.className = "action";
			b.onclick = () => {
				fn();
				save();
				draw();
			};
			panel.append(b, document.createElement("br"));
		}
		if (active === "Notes") {
			const area = document.createElement("textarea");
			area.placeholder = "Start a note…";
			area.setAttribute("aria-label", "Note");
			const note = e.notes.find(n=>n.id===e.activeNoteId);
			area.value = note.text;
			area.maxLength = 10000;
			area.oninput = () => {
				note.text = area.value;
				save();
			};
			panel.append(area);
			area.focus();
			action("Save a copy", () => {
				const link = document.createElement("a");
				link.href = URL.createObjectURL(
					new Blob([note.text], { type: "text/plain" }),
				);
				link.download = "Orbit Note.txt";
				link.click();
				setTimeout(() => URL.revokeObjectURL(link.href), 1000);
			});
		} else if (active === "Tasks") {
			const form = document.createElement("form");
			form.innerHTML =
				'<input required maxlength="140" aria-label="New task" placeholder="Add a task and press Enter"><button class="action">Add</button>';
			panel.append(form);
			const field = form.querySelector("input");
			field.focus();
			e.tasks ??= [];
			form.onsubmit = (event) => {
				event.preventDefault();
				if (!field.value.trim()) return;
				e.tasks.push({ id: OrbitStorage.uuid(), text: field.value.trim(), done: false });
				save();
				draw();
			};
			for (const task of e.tasks) {
				const row = document.createElement("label");
				const box = document.createElement("input");
				box.type = "checkbox";
				box.checked = task.done;
				box.onchange = () => {
					task.done = box.checked;
					save();
				};
				row.append(box, document.createTextNode(task.text));
				panel.append(row);
			}
			if (e.tasks.some((t) => t.done))
				action(
					"Clear completed",
					() => (e.tasks = e.tasks.filter((t) => !t.done)),
				);
		} else if (active === "Settings") {
			action(
				e.night ? "Day wallpaper" : "Night wallpaper",
				() => (e.night = !e.night),
			);
			if (glass || p.version === 18)
				action(
					e.alt ? "Color icons" : glass ? "Clear icons" : "Dark icons",
					() => (e.alt = !e.alt),
				);
		} else if (active === "Timer") {
			const out = document.createElement("h1");
			out.id = "elapsed";
			panel.append(out);
			action(e.start ? "Pause" : "Start", () => {
				if (e.start) {
					e.duration = (e.duration || 0) + (Date.now() - e.start) / 1000;
					e.start = null;
				} else e.start = Date.now();
			});
			action("Reset", () => {
				e.duration = 0;
				e.start = null;
			});
		} else {
			const about = document.createElement("p");
			about.textContent =
				e.name +
				" · " +
				label(p) +
				" · " +
				p.id +
				". Saved in this browser. This original interface runs built-in tools only.";
			panel.append(about);
		}
	}
	tick();
	notifyClient();
}
document.addEventListener("keydown", (event) => {
	if (
		event.key === "Escape" &&
		!document.querySelector("dialog[open]") &&
		active
	) {
		active = "";
		draw();
	}
});
// The reviewed client entrypoint is trusted. This is a UI API, not a sandbox.
const listeners = new Set();
function snapshot() {
	return Object.freeze({
		family: p.family,
		profile: p.id,
		index: state.index,
		active: active || null,
		tools: Object.freeze(Object.keys(icons)),
		workspaces: Object.freeze(state.items.map((item, index) =>
			Object.freeze({
				id: item.id ?? null,
				index,
				name: item.name,
				profile: item.profile,
				target: item.target,
			}),
		)),
	});
}
function notifyClient() {
	if (!listeners.size) return;
	const current = snapshot();
	for (const listener of [...listeners]) {
		try {
			listener(current);
		} catch (error) {
			console.error("Orbit client render failed", error);
		}
	}
}
const workspaceAPI = Object.freeze({
	snapshot,
	open(tool) {
		if (typeof tool !== "string" || !Object.hasOwn(icons, tool)) {
			throw new RangeError("Unknown Orbit tool");
		}
		active = tool;
		draw();
	},
	home() {
		active = "";
		draw();
	},
	switch(target) {
		const index = typeof target === "string"
			? state.items.findIndex(item => item.id === target)
			: target;
		if (!Number.isInteger(index) || index < 0 || index >= state.items.length) {
			throw new RangeError("Unknown Orbit workspace");
		}
		switchTo(index);
	},
	subscribe(listener) {
		if (typeof listener !== "function") throw new TypeError("Expected a listener");
		listeners.add(listener);
		return () => listeners.delete(listener);
	},
});
let clientInit;
let shellReady = false;
window.Orbit = Object.freeze({
	mountClient(major, init) {
		if (major !== 1) throw new RangeError("Unsupported Orbit interface version");
		if (typeof init !== "function") throw new TypeError("Expected a client initializer");
		if (clientInit) throw new Error("An Orbit client is already registered");
		clientInit = init;
		if (shellReady) init(workspaceAPI);
	},
});
async function start() {
  const header = document.querySelector("header");
  header.inert=true;
  try {
    store=await OrbitStorage.open(profiles,initial, message=>status("error",message));
  } catch(error) {
    recovery=error.recovery;
    status("error", "Unable to open workspaces. Your saved data has been left in place. " + error.message);
    return;
  }
  state=store.state;
  status("saved","Saved");
  header.inert=false;
  switchTo(state.index);
shellReady = true;
clientInit?.(workspaceAPI);
setInterval(tick, 1000);
}
start();
})();
