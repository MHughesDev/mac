const $ = (id) => document.getElementById(id);
const env = (p, name, target) => ({
	profile: p.id,
	name,
	target: target || p.version + ".0",
	note: "",
	night: false,
	alt: false,
});
const key = "orbit/desktop/1";
const state = JSON.parse(localStorage.getItem(key) || "null") || {
	items: [env(profiles.at(-1), "My desktop")],
	index: 0,
};
const save = () => localStorage.setItem(key, JSON.stringify(state));
const profile = (e) => profiles.find((p) => p.id === e.profile);
const family = () => "macOS";
const label = (p) => family(p) + " " + p.version + " style · " + p.name;
let e,
	p,
	active = "";
function switchTo(i) {
	state.index = i;
	e = state.items[i];
	p = profile(e);
	active = "";
	save();
	$("environment").replaceChildren();
	state.items.forEach((x, n) => {
		if (profile(x).family === p.family)
			$("environment").add(new Option(x.name, n));
	});
	$("environment").value = i;
	$("details").innerHTML = "<b>" + label(p) + "</b><p>" + p.features + ".</p>";
	$("caption").textContent =
		"Target " + family(p) + " " + e.target + " · Interface preview only";
	$("min").value = "";
	check();
	draw();
}
function check() {
	const min = $("min").value.trim();
	$("check").textContent = !min
		? "Compare against " +
			family(p) +
			" " +
			e.target +
			". Native apps cannot run here."
		: {
				invalid: "Enter a version like 17.5.1.",
				below: "Below the app’s minimum version.",
				meets: "Meets the version minimum. App compatibility is unverified.",
			}[compare(e.target, min)];
}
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
	document.querySelector("dialog").showModal();
};
$("profile").onchange = resetTarget;
$("target").oninput = () => $("target").setCustomValidity("");
$("cancel").onclick = () => document.querySelector("dialog").close();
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
	state.items.push(env(preset, $("title").value.trim(), t.value));
	document.querySelector("dialog").close();
	switchTo(state.items.length - 1);
};
const icons = {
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
		(false ? name : "") +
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
	const phone = false,
		glass = p.version === 26;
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
		const panel = document.createElement("div");
		panel.className = "panel";
		panel.innerHTML =
			'<button class="close" aria-label="Close">×</button><h2>' +
			active +
			"</h2>";
		root.append(panel);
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
			area.value = e.note;
			area.maxLength = 10000;
			area.oninput = () => {
				e.note = area.value;
				save();
			};
			panel.append(area);
			area.focus();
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
}
document.addEventListener("keydown", (event) => {
	if (
		event.key === "Escape" &&
		!document.querySelector("dialog").open &&
		active
	) {
		active = "";
		draw();
	}
});
switchTo(state.index);
setInterval(tick, 1000);
