import assert from "node:assert/strict";
import { setImmediate } from "node:timers/promises";
import { test } from "node:test";
import extension from "../index.ts";

const result = (code = 0, stdout = "") => ({ code, stdout, stderr: "", killed: false });
const authenticated = () => result(0, JSON.stringify({
	authenticated: true,
	site: "example.test",
	expires_at: "2030-01-01T12:00:00Z",
}));

function harness(t, exec, hasUI = true) {
	const handlers = new Map();
	const tools = new Map();
	const statuses = [];
	const calls = [];
	extension({
		on: (event, handler) => handlers.set(event, handler),
		registerTool: (tool) => tools.set(tool.name, tool),
		registerCommand() {},
		exec: (command, args, options) => {
			calls.push({ command, args, options });
			return exec(command, args, options);
		},
	});
	const ctx = { hasUI, ui: { setStatus: (...args) => statuses.push(args) } };
	const start = () => handlers.get("session_start")({ reason: "startup" }, ctx);
	const shutdown = () => handlers.get("session_shutdown")({ reason: "quit" }, ctx);
	t.after(shutdown);
	return { start, shutdown, tools, statuses, calls };
}

test("startup returns immediately while the probe is pending, then updates the footer", async (t) => {
	const probe = Promise.withResolvers();
	const h = harness(t, (_command, args) => args[0] === "--version" ? probe.promise : authenticated());
	assert.equal(h.start(), undefined);
	assert.deepEqual(h.calls.map(({ args }) => args), [["--version"]]);
	assert.deepEqual(h.statuses, [["dd-pup", "pup: checking auth…"]]);
	assert.equal(h.calls[0].options.timeout, 5_000);
	assert.equal(h.calls[0].options.signal.aborted, false);

	probe.resolve(result());
	await setImmediate();
	assert.deepEqual(h.calls.map(({ args }) => args), [["--version"], ["auth", "status"]]);
	assert.equal(h.calls[1].options.timeout, 8_000);
	assert.equal(h.calls[1].options.signal, h.calls[0].options.signal);
	assert.deepEqual(h.statuses.at(-1), ["dd-pup", "pup: ✓ example.test (exp 2030-01-01 12:00:00)"]);
});

test("headless sessions skip display-only subprocesses but retain tools", async (t) => {
	const h = harness(t, () => result(0, "{}"), false);
	assert.equal(h.start(), undefined);
	assert.deepEqual(h.calls, []);
	assert.deepEqual(h.statuses, []);
	const output = await h.tools.get("pup_run").execute("call", { args: ["--version"] });
	assert.equal(output.isError, false);
	assert.equal(h.calls.length, 1);
});

test("tools still recover from auth failures while the startup check is pending", async (t) => {
	const probe = Promise.withResolvers();
	let attempts = 0;
	const h = harness(t, (_command, args) => {
		if (args[0] === "--version") return probe.promise;
		if (args[0] === "auth") return result();
		return ++attempts === 1 ? { ...result(1), stderr: "401 unauthorized" } : result(0, "{}");
	});
	h.start();
	const output = await h.tools.get("pup_run").execute("call", { args: ["monitors", "list"] });
	assert.equal(output.isError, false);
	assert.equal(output.details.refreshed, true);
	assert.deepEqual(h.calls.slice(1).map(({ args }) => args), [
		["monitors", "list", "--output", "json"],
		["auth", "refresh"],
		["monitors", "list", "--output", "json"],
	]);
	assert.equal(h.statuses.length, 1);
});

test("a missing executable still produces installation instructions", async (t) => {
	const h = harness(t, () => result(127));
	h.start();
	await setImmediate();
	assert.match(h.statuses.at(-1)[1], /NOT FOUND.*brew install pup/);
	assert.equal(h.calls.length, 1);
});

for (const [name, response] of [
	["failed auth status", result(1)],
	["signed out", result(0, '{"authenticated":false}')],
	["invalid auth output", result(0, "not json")],
]) {
	test(`${name} updates the footer without blocking startup`, async (t) => {
		const h = harness(t, (_command, args) => args[0] === "--version" ? result() : response);
		assert.equal(h.start(), undefined);
		await setImmediate();
		assert.deepEqual(h.statuses.at(-1), ["dd-pup", "pup: unauthenticated"]);
	});
}

for (const phase of ["probe", "auth"]) {
	test(`a rejected ${phase} reports an unavailable check without an unhandled rejection`, async (t) => {
		const h = harness(t, async (_command, args) => {
			if (phase === "auth" && args[0] === "--version") return result();
			throw new Error("subprocess failed");
		});
		h.start();
		await setImmediate();
		assert.deepEqual(h.statuses.at(-1), ["dd-pup", "pup: auth check unavailable (use /pup-auth)"]);
	});

	for (const outcome of ["resolve", "reject"]) {
		test(`shutdown cancels a pending ${phase} and ignores its late ${outcome}`, async (t) => {
			const pending = Promise.withResolvers();
			const h = harness(t, (_command, args) =>
				phase === "auth" && args[0] === "--version" ? result() : pending.promise);
			h.start();
			await setImmediate();
			const call = h.calls.at(-1);
			assert.equal(call.options.signal.aborted, false);
			h.shutdown();
			h.shutdown(); // Cleanup is idempotent.
			assert.equal(call.options.signal.aborted, true);
			const callsBeforeCompletion = h.calls.length;
			if (outcome === "resolve") pending.resolve(authenticated());
			else pending.reject(new Error("late subprocess failure"));
			await setImmediate();
			assert.equal(h.calls.length, callsBeforeCompletion);
			assert.deepEqual(h.statuses, [["dd-pup", "pup: checking auth…"]]);
		});
	}
}

test("a repeated start aborts the previous check and suppresses its result", async (t) => {
	const probes = [Promise.withResolvers(), Promise.withResolvers()];
	let index = 0;
	const h = harness(t, (_command, args) => args[0] === "--version" ? probes[index++].promise : authenticated());
	h.start();
	h.start();
	assert.equal(h.calls[0].options.signal.aborted, true);
	assert.equal(h.calls[1].options.signal.aborted, false);
	probes[0].resolve(result(127));
	probes[1].resolve(result());
	await setImmediate();
	assert.equal(h.calls.length, 3);
	assert.match(h.statuses.at(-1)[1], /✓ example.test/);
	assert.equal(h.statuses.some(([, text]) => text.includes("NOT FOUND")), false);
});
