// Shared validation for trusted, checked-in client catalogs. Never load user files here.
const assert = require("node:assert/strict");

const preserved = {
  desktop: ["desktop-15-r1", "desktop-26-r1"],
  mobile: ["mobile-17-r1", "mobile-18-r1", "mobile-26-r1"],
};

function validateCatalog({ profiles, version, compare }, family) {
  assert.ok(Object.hasOwn(preserved, family), "Unknown family");
  assert.ok(Array.isArray(profiles) && profiles.length, "Empty catalog");
  const ids = new Set();
  for (const profile of profiles) {
    assert.equal(profile.family, family);
    assert.ok(Number.isSafeInteger(profile.version) && profile.version > 0);
    assert.match(profile.id, new RegExp("^" + family + "-" + profile.version + "-r[1-9][0-9]*$"));
    assert.ok(!ids.has(profile.id), "Duplicate profile ID");
    ids.add(profile.id);
    for (const text of [profile.name, profile.features]) {
      assert.equal(typeof text, "string");
      assert.ok(text.trim() && !/[<>]/.test(text), "Expected plain text");
    }
    assert.equal(compare(profile.version + ".0", String(profile.version)), "meets");
  }
  for (const id of preserved[family]) assert.ok(ids.has(id), "Lost saved profile " + id);
  assert.equal(version("beta"), null);
  assert.equal(compare("18.10", "18.9"), "meets");
  assert.equal(compare("17.5", "17.5.1"), "below");
  assert.equal(compare("17", "beta"), "invalid");
}

module.exports = { validateCatalog };
