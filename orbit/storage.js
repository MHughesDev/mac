/** Local persistence, with one independent database per client family. */
const OrbitStorage = (() => {
	const stores = ["metadata", "workspaces", "documents", "preferences"];
	const stale =
		"Another tab saved a newer version. Download your copy before reloading.";
	const uuid = () => crypto.randomUUID();
	const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
	function check(ok) {
		if (!ok) throw new Error("Workspace data could not be validated.");
	}

	function upgradeItem(item) {
		const noteId = uuid();
		const { note, tasks = [], ...workspace } = item;
		return {
			...workspace,
			id: uuid(),
			activeNoteId: noteId,
			notes: [{ id: noteId, title: "", text: note }],
			tasks: tasks.map((task) => ({ ...task, id: uuid() })),
		};
	}

	function validate(state, profiles) {
		const { items, index } = state;
		check(Array.isArray(items) && Number.isInteger(index) && !!items[index]);
		const ids = new Set();
		function identity(id) {
			check(
				typeof id === "string" &&
					/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i.test(id) &&
					!ids.has(id),
			);
			ids.add(id);
		}
		for (const item of items) {
			identity(item.id);
			if (!profiles.some((p) => p.id === item.profile))
				throw new Error("Missing interface profile: " + item.profile);
			check(
				typeof item.name === "string" &&
					item.name.trim() &&
					typeof item.target === "string" &&
					version(item.target) !== null &&
					typeof item.night === "boolean" &&
					typeof item.alt === "boolean",
			);
			for (const value of [item.start, item.duration])
				check(value == null || Number.isFinite(value));
			check(
				Array.isArray(item.notes) &&
					item.notes.some((n) => n.id === item.activeNoteId),
			);
			for (const note of item.notes) {
				identity(note.id);
				check(typeof note.text === "string" && typeof note.title === "string");
			}
			check(Array.isArray(item.tasks));
			check(item.taskDraft === undefined || typeof item.taskDraft === "string");
			for (const task of item.tasks) {
				identity(task.id);
				check(task.draft === undefined || typeof task.draft === "string");
				check(typeof task.text === "string" && typeof task.done === "boolean");
			}
		}
	}

	function openDatabase(name) {
		return new Promise((resolve, reject) => {
			const request = indexedDB.open(name, 2);
			request.onupgradeneeded = () => {
				for (const store of stores)
					request.result.createObjectStore(store, { keyPath: "id" });
			};
			request.onerror = () => reject(request.error);
			request.onblocked = () =>
				reject(new Error("Close other Orbit tabs and retry."));
			request.onsuccess = () => {
				const db = request.result;
				db.onversionchange = () => db.close();
				resolve(db);
			};
		});
	}

	// Run the synchronous callback while the last IDB request keeps the transaction live.
	function transact(db, fn) {
		return new Promise((resolve, reject) => {
			const tx = db.transaction(stores, "readwrite");
			const rows = {};
			let result,
				failure,
				pending = stores.length;
			tx.oncomplete = () => resolve(result);
			tx.onabort = () =>
				reject(
					failure || tx.error || new Error("Storage transaction interrupted."),
				);
			for (const name of stores) {
				const request = tx.objectStore(name).getAll();
				request.onsuccess = () => {
					rows[name] = request.result;
					if (--pending) return;
					try {
						result = fn(rows, tx);
					} catch (error) {
						failure = error;
						tx.abort();
					}
				};
			}
		});
	}

	function encode(state, previous, pending = false) {
		const old = new Map(previous.documents.map((d) => [d.id, d]));
		const rows = {
			metadata: [
				{
					id: "state",
					schema: 2,
					revision: (previous.metadata[0]?.revision || 0) + 1,
					activeId: state.items[state.index].id,
					order: state.items.map((item) => item.id),
					pending,
				},
			],
			workspaces: [],
			documents: [],
			preferences: [],
		};
		for (const item of state.items) {
			const { notes, night, alt, ...workspace } = item;
			rows.workspaces.push({ ...workspace, noteIds: notes.map((n) => n.id) });
			rows.preferences.push({ id: item.id, night, alt });
			for (const note of notes) {
				const stored = old.get(note.id);
				const record = {
					id: note.id,
					workspaceId: item.id,
					revision: stored?.revision || 0,
					title: note.title,
					text: note.text,
				};
				if (!same(record, stored)) record.revision++;
				rows.documents.push(record);
			}
		}
		return rows;
	}

	function write(tx, previous, rows) {
		for (const name of stores) {
			const store = tx.objectStore(name),
				old = new Map(previous[name].map((row) => [row.id, row]));
			for (const row of rows[name]) {
				if (!same(row, old.get(row.id))) store.put(row);
				old.delete(row.id);
			}
			for (const id of old.keys()) store.delete(id);
		}
	}

	function decode(rows, profiles) {
		const meta = rows.metadata[0];
		check(
			rows.metadata.length === 1 &&
				meta.id === "state" &&
				meta.schema === 2 &&
				Number.isSafeInteger(meta.revision) &&
				meta.revision > 0 &&
				typeof meta.pending === "boolean",
		);
		const maps = stores
			.slice(1)
			.map((name) => new Map(rows[name].map((row) => [row.id, row])));
		const [spaces, docs, prefs] = maps;
		function take(map, id) {
			check(map.has(id));
			const row = map.get(id);
			map.delete(id);
			return row;
		}
		const items = meta.order.map((id) => {
			const { noteIds, ...workspace } = take(spaces, id);
			const { night, alt } = take(prefs, id);
			const notes = noteIds.map((noteId) => {
				const { workspaceId, revision, ...note } = take(docs, noteId);
				check(
					workspaceId === id && Number.isSafeInteger(revision) && revision > 0,
				);
				return note;
			});
			return { ...workspace, notes, night, alt };
		});
		check(maps.every((map) => map.size === 0));
		const state = { items, index: meta.order.indexOf(meta.activeId) };
		validate(state, profiles);
		return state;
	}

	async function open(profiles, initial, notify) {
		const prefix = "orbit/" + profiles[0].family + "/";
		const name = prefix + "2";
		let db, recovery;
		async function initialize() {
			db = await openDatabase(name);
			await transact(db, (rows, tx) => {
				if (rows.metadata.length) return;
				check(stores.every((key) => rows[key].length === 0));
				const raw = localStorage.getItem(prefix + "1");
				recovery = raw;
				const legacy = raw === null ? initial : JSON.parse(raw);
				const state = {
					index: legacy.index,
					items: legacy.items.map(upgradeItem),
				};
				validate(state, profiles);
				write(tx, rows, encode(state, rows, true));
			});
			// Verify persisted bytes against the original before activating v2, even after interruption.
			return transact(db, (rows, tx) => {
				recovery = JSON.stringify(rows);
				const state = decode(rows, profiles);
				const meta = rows.metadata[0];
				if (meta.pending) {
					const raw = localStorage.getItem(prefix + "1");
					recovery = raw ?? recovery;
					const original = raw === null ? initial : JSON.parse(raw);
					check(
						original.index === state.index &&
							original.items.length === state.items.length,
					);
					state.items.forEach((item, i) => {
						const source = original.items[i];
						for (const key of [
							"profile",
							"target",
							"name",
							"night",
							"alt",
							"duration",
							"start",
						])
							check(item[key] === source[key]);
						check(
							item.notes.length === 1 && item.notes[0].text === source.note,
						);
						const tasks = source.tasks || [];
						check(
							tasks.length === item.tasks.length &&
								tasks.every(
									(t, j) =>
										t.done === item.tasks[j].done &&
										t.text === item.tasks[j].text,
								),
						);
					});
					meta.pending = false;
					tx.objectStore("metadata").put(meta);
				}
				return { state, rows };
			});
		}
		let data;
		try {
			data = await (navigator.locks
				? navigator.locks.request(name, initialize)
				: initialize());
		} catch (error) {
			db?.close();
			if (recovery === undefined) {
				try {
					recovery = localStorage.getItem(prefix + "1");
				} catch {
					/* Browser denied both stores. */
				}
			}
			throw Object.assign(new Error(error.message), { recovery });
		}
		let expected = data.rows;
		const channel =
			typeof BroadcastChannel === "function"
				? new BroadcastChannel(name)
				: null;
		if (channel)
			channel.onmessage = ({ data }) => {
				if (data.revision > expected.metadata[0].revision) notify(stale);
			};

		async function commit(state) {
			validate(state, profiles);
			const next = await transact(db, (rows, tx) => {
				const revisions = new Map(
					expected.documents.map((doc) => [doc.id, doc.revision]),
				);
				if (
					rows.metadata[0]?.revision !== expected.metadata[0].revision ||
					rows.documents.length !== revisions.size ||
					rows.documents.some((doc) => revisions.get(doc.id) !== doc.revision)
				)
					throw new Error(stale);
				const updated = encode(state, rows);
				write(tx, rows, updated);
				return updated;
			});
			expected = next;
			channel?.postMessage({ revision: next.metadata[0].revision });
		}
		function exportCopy(state) {
			const {
				metadata: [meta],
			} = expected;
			return JSON.stringify({
				schema: 2,
				revision: meta.revision,
				activeId: state.items[state.index].id,
				workspaces: Object.fromEntries(
					state.items.map((item) => [item.id, item]),
				),
			});
		}
		return {
			state: data.state,
			commit,
			exportCopy,
			portableCopy: (item) =>
				portableCopy(item, profiles, expected.metadata[0].revision),
		};
	}
	// Explicit projection keeps local permissions, window state and host IDs private.
	const limit = 8 * 1024 * 1024;
	function project(item) {
		const {
			id,
			name,
			profile,
			target,
			night,
			alt,
			notes,
			activeNoteId,
			taskDraft,
			tasks,
		} = item;
		return {
			id,
			name,
			profile,
			target,
			night,
			alt,
			activeNoteId,
			duration:
				(item.duration ?? 0) +
				(item.start ? Math.max(0, Date.now() - item.start) / 1000 : 0),
			taskDraft,
			tasks: tasks.map(({ id, text, done, draft }) => ({
				id,
				text,
				done,
				draft,
			})),
			notes: notes.map(({ id, title, text }) => ({ id, title, text })),
		};
	}
	function checkKeys(record, keys) {
		check(record && typeof record === "object" && !Array.isArray(record));
		check(Object.keys(record).every((key) => keys.includes(key)));
	}
	function checkSize(bytes) {
		if (bytes > limit)
			throw new Error("Choose a workspace file no larger than 8 MiB.");
	}
	function portableCopy(item, profiles, revision) {
		const copy = JSON.stringify({
			schema: 2,
			revision,
			family: profiles[0].family,
			activeId: item.id,
			workspaces: { [item.id]: project(item) },
		});
		checkSize(new Blob([copy]).size);
		readPortable(copy, profiles);
		return copy;
	}
	function readPortable(text, profiles) {
		let data;
		try {
			data = JSON.parse(text);
		} catch {
			throw new Error("Choose a valid JSON workspace backup.");
		}
		checkKeys(data, ["schema", "revision", "family", "activeId", "workspaces"]);
		if (data.schema !== 2)
			throw new Error("Unsupported workspace backup version.");
		check(Number.isSafeInteger(data.revision) && data.revision > 0);
		if (data.family !== profiles[0].family)
			throw new Error("Choose a backup from the same Orbit family.");
		checkKeys(data.workspaces, [data.activeId]);
		const item = data.workspaces[data.activeId];
		checkKeys(item, [
			"id",
			"name",
			"profile",
			"target",
			"night",
			"alt",
			"duration",
			"tasks",
			"notes",
			"taskDraft",
			"activeNoteId",
		]);
		check(
			item.id === data.activeId &&
				Array.isArray(item.notes) &&
				Array.isArray(item.tasks),
		);
		check(item.notes.length <= 10000 && item.tasks.length <= 10000);
		for (const task of item.tasks)
			checkKeys(task, ["id", "text", "done", "draft"]);
		for (const note of item.notes) checkKeys(note, ["id", "title", "text"]);
		check(typeof item.profile === "string" && item.profile.length <= 100);
		validate({ items: [item], index: 0 }, profiles);
		check(item.name.length <= 32 && item.target.length <= 16);
		check(
			Number(item.target.split(".")[0]) ===
				profiles.find((p) => p.id === item.profile).version,
		);
		check(
			Number.isFinite(item.duration) &&
				item.duration >= 0 &&
				item.duration <= Number.MAX_SAFE_INTEGER,
		);
		check((item.taskDraft ?? "").length <= 140);
		for (const task of item.tasks)
			check(
				task.text.trim() &&
					task.text.length <= 140 &&
					(task.draft ?? "").length <= 140,
			);
		for (const note of item.notes)
			check(note.title.length <= 140 && note.text.length <= 10000);
		item.id = uuid();
		for (const task of item.tasks) task.id = uuid();
		const current = item.notes.find((n) => n.id === item.activeNoteId);
		for (const note of item.notes) note.id = uuid();
		item.activeNoteId = current.id;
		return item;
	}
	async function importFile(file, profiles) {
		checkSize(file.size);
		const text = new TextDecoder("utf-8", { fatal: true }).decode(
			await file.arrayBuffer(),
		);
		return readPortable(text, profiles);
	}

	return { open, upgradeItem, uuid, importFile };
})();
