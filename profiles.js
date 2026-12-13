const profiles = [
	{
		id: "desktop-15-r1",
		family: "desktop",
		version: 15,
		name: "Horizon",
		features: "Desktop dock and an opaque menu bar",
	},
	{
		id: "desktop-26-r1",
		family: "desktop",
		version: 26,
		name: "Prism",
		features: "Translucent menu bar and optional clear icons",
	},
];
function version(s) {
	if (!/^(0|[1-9]\d{0,3})(\.(0|[1-9]\d{0,3})){0,2}$/.test(s)) return null;
	const [major, minor = 0, patch = 0] = s.split(".").map(Number);
	return major * 1e8 + minor * 1e4 + patch;
}
function compare(target, minimum) {
	const a = version(target),
		b = version(minimum);
	if (a === null || b === null) return "invalid";
	return a < b ? "below" : "meets";
}
if (typeof module !== "undefined")
	module.exports = { profiles, version, compare };
