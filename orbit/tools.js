window.OrbitTools = (() => {
	// Undo belongs to the open session. Keep removed content out of storage.
	const deletedNotes = new WeakMap();
	const clearedTasks = new WeakMap();

	function element(tag, className, text) {
		const node = document.createElement(tag);
		if (className) node.className = className;
		if (text) node.textContent = text;
		return node;
	}
	function button(text, run, primary = false) {
		const node = element("button", primary ? "action" : "tool-button", text);
		node.type = run ? "button" : "submit";
		if (run) node.onclick = run;
		return node;
	}
	function field(label, placeholder, maxLength, value = "") {
		const input = element("input");
		input.setAttribute("aria-label", label);
		input.placeholder = placeholder;
		input.maxLength = maxLength;
		input.value = value;
		return input;
	}

	function notes(root, { item, save }) {
		const search = field("Search notes", "Search notes", 140);
		search.type = "search";
		const list = element("select");
		list.setAttribute("aria-label", "Notes list");
		const title = field("Note title", "Untitled", 140);
		const area = element("textarea");
		area.setAttribute("aria-label", "Note");
		area.placeholder = "Start a note…";
		area.maxLength = 10000;
		const toolbar = element("div", "tool-row");
		const actions = element("div", "tool-row");
		let note = item.notes.find((n) => n.id === item.activeNoteId);
		const label = (n) =>
			n.title.trim() || n.text.trim().split("\n")[0].slice(0, 60) || "Untitled";
		function results() {
			const query = search.value.trim().toLowerCase();
			const matches = item.notes.filter((n) =>
				(n.title + "\n" + n.text).toLowerCase().includes(query),
			);
			list.replaceChildren(...matches.map((n) => new Option(label(n), n.id)));
			list.disabled = !matches.length;
			if (!matches.includes(note))
				list.prepend(
					new Option(matches.length ? "Choose a result" : "No matches", ""),
				);
			list.value = matches.includes(note) ? note.id : "";
		}
		function select(next) {
			note = next;
			item.activeNoteId = note.id;
			title.value = note.title;
			area.value = note.text;
			search.value = "";
			remove.hidden = item.notes.length === 1;
			undo.hidden = !deletedNotes.has(item);
			results();
		}
		function activate(next) {
			select(next);
			save();
			area.focus();
		}
		search.oninput = results;
		list.onchange = () => {
			if (list.value) activate(item.notes.find((n) => n.id === list.value));
		};
		title.oninput = area.oninput = () => {
			note.title = title.value;
			note.text = area.value;
			results();
			save();
		};
		const create = button(
			"New note",
			() => {
				const next = { id: OrbitStorage.uuid(), title: "", text: "" };
				item.notes.push(next);
				activate(next);
				title.focus();
			},
			true,
		);
		const remove = button("Delete note", () => {
			const index = item.notes.indexOf(note);
			deletedNotes.set(item, { note, index });
			item.notes.splice(index, 1);
			activate(item.notes[index] ?? item.notes.at(-1));
		});
		const undo = button("Undo delete", () => {
			const previous = deletedNotes.get(item);
			deletedNotes.delete(item);
			item.notes.splice(previous.index, 0, previous.note);
			activate(previous.note);
		});
		const download = button("Save a copy", () => {
			const content = note.title ? note.title + "\n\n" + note.text : note.text;
			const link = element("a");
			link.href = URL.createObjectURL(
				new Blob([content], { type: "text/plain;charset=utf-8" }),
			);
			link.download = "Orbit Note.txt";
			link.click();
			setTimeout(() => URL.revokeObjectURL(link.href), 1000);
		});
		toolbar.append(list, create);
		actions.append(download, remove, undo);
		root.append(search, toolbar, title, area, actions);
		select(note);
		area.focus();
	}

	function tasks(root, { item, save }) {
		const add = element("form", "tool-row");
		const fieldNew = field("New task", "Add a task", 140, item.taskDraft);
		fieldNew.required = true;
		fieldNew.oninput = () => {
			item.taskDraft = fieldNew.value;
			save();
		};
		add.append(fieldNew, button("Add", null, true));
		const rows = element("div", "task-list");
		const actions = element("div", "tool-row");
		const clear = button("Clear completed", () => {
			const removed = [];
			item.tasks = item.tasks.filter((task, index) => {
				if (task.done) removed.push({ task, index });
				return !task.done;
			});
			clearedTasks.set(item, removed);
			refresh();
			undo.focus();
		});
		const undo = button("Undo clear", () => {
			for (const { task, index } of clearedTasks.get(item))
				item.tasks.splice(index, 0, task);
			clearedTasks.delete(item);
			refresh();
			fieldNew.focus();
		});
		actions.append(clear, undo);
		root.append(add, rows, actions);
		add.onsubmit = (event) => {
			event.preventDefault();
			if (!fieldNew.value.trim()) return;
			item.tasks.push({
				id: OrbitStorage.uuid(),
				text: fieldNew.value.trim(),
				done: false,
			});
			fieldNew.value = "";
			delete item.taskDraft;
			refresh();
			fieldNew.focus();
		};
		function render(task) {
			const row = element("form", "tool-row");
			if (task.draft !== undefined) {
				const edit = field("Edit task", "Task", 140, task.draft);
				edit.required = true;
				edit.oninput = () => {
					task.draft = edit.value;
					save();
				};
				function finish() {
					delete task.draft;
					refresh();
					fieldNew.focus();
				}
				row.onsubmit = (event) => {
					event.preventDefault();
					if (!edit.value.trim()) return;
					task.text = edit.value.trim();
					finish();
				};
				row.append(edit, button("Save", null, true), button("Cancel", finish));
			} else {
				const label = element("label");
				const check = element("input");
				check.type = "checkbox";
				check.checked = task.done;
				check.onchange = () => {
					task.done = check.checked;
					updateActions();
					save();
				};
				label.append(check, document.createTextNode(task.text));
				const edit = button("Edit", () => {
					task.draft = task.text;
					refresh();
					rows.children[item.tasks.indexOf(task)]
						.querySelector("input")
						.focus();
				});
				row.append(label, edit);
			}
			return row;
		}
		function updateActions() {
			clear.hidden = !item.tasks.some((t) => t.done);
			undo.hidden = !clearedTasks.has(item);
		}
		function draw() {
			rows.replaceChildren(...item.tasks.map(render));
			updateActions();
		}
		function refresh() {
			draw();
			save();
		}
		draw();
		fieldNew.focus();
	}
	function timer(root, { item, save }) {
		const out = element("h1");
		out.id = "elapsed";
		const elapsed = () =>
			(item.duration || 0) +
			(item.start ? (Date.now() - item.start) / 1000 : 0);
		function tick() {
			out.textContent = Math.floor(elapsed()) + " s";
		}
		const toggle = button(
			"",
			() => {
				item.duration = elapsed();
				item.start = item.start ? null : Date.now();
				update();
			},
			true,
		);
		const reset = button("Reset", () => {
			item.duration = 0;
			item.start = null;
			update();
		});
		function update() {
			tick();
			toggle.textContent = item.start ? "Pause" : "Start";
			save();
		}
		toggle.textContent = item.start ? "Pause" : "Start";
		root.append(out, toggle, reset);
		tick();
		const interval = setInterval(tick, 1000);
		return () => clearInterval(interval);
	}
	function mount(name, container, context) {
		const content = element("div", "orbit-tool");
		container.append(content);
		return { Notes: notes, Tasks: tasks, Timer: timer }[name](content, context);
	}
	return Object.freeze({ mount });
})();
