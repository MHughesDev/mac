Orbit.mountClient(1, (api) => {
	const heading = document.createElement("h1");
	heading.className = "fixture-heading";
	const render = ({ active, workspaces, index }) => {
		heading.textContent = workspaces[index].name;
		heading.hidden = active !== null;
		document.getElementById("device").prepend(heading);
	};
	render(api.snapshot());
	api.subscribe(render);
	// Test driver for command and subscription checks.
	window.fixture = api;
});
