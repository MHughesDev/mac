const { test } = require("node:test");
const assert = require("node:assert/strict");
const { compare, profiles } = require("./profiles");
test("numeric OS comparisons", () => {
	for (const [target, min, result] of [
		["18.10", "18.9", "meets"],
		["17.5", "17.5.1", "below"],
		["26", "26.0.0", "meets"],
		["18", "26", "below"],
		["18", "17.beta", "invalid"],
		["18..1", "17", "invalid"],
	])
		assert.equal(compare(target, min), result);
});
test("revisioned profiles", () => {
	assert.equal(new Set(profiles.map((p) => p.id)).size, profiles.length);
	for (const p of profiles)
		assert.equal(p.id, p.family + "-" + p.version + "-r1");
});
