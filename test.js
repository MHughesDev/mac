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
const { validateCatalog } = require("./orbit/catalog-contract.cjs");
const catalog = require("./profiles");
test("desktop honors the shared contract", () => validateCatalog(catalog, "desktop"));
test("saved IDs survive new revisions", () => {
  const next = { ...profiles[0], id: "desktop-15-r2" };
  validateCatalog({ ...catalog, profiles: [...profiles, next] }, "desktop");
  assert.throws(() => validateCatalog({ ...catalog, profiles: [next] }, "desktop"), /Lost saved/);
});
test("reject incompatible profiles", () => {
  for (const replacement of [{family:"mobile"}, {features:"<button>"}, {id:"desktop-15-r0"}]) {
    const bad = [{...profiles[0], ...replacement}, ...profiles.slice(1)];
    assert.throws(() => validateCatalog({...catalog, profiles:bad}, "desktop"));
  }
});
