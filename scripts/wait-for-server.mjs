const baseUrl = process.env.TOPO_CODE_SERVER_URL ?? "http://127.0.0.1:4780";
const healthUrl = new URL("/api/health", baseUrl);
const timeoutMs = Number(process.env.TOPO_CODE_SERVER_WAIT_TIMEOUT_MS ?? 600_000);
const deadline = Date.now() + timeoutMs;

console.log(`waiting for Topo Code API at ${healthUrl} ...`);

while (Date.now() < deadline) {
  try {
    const res = await fetch(healthUrl, { signal: AbortSignal.timeout(1_000) });
    if (res.ok) {
      console.log(`Topo Code API is ready at ${baseUrl}`);
      process.exit(0);
    }
  } catch {
    // Server is still compiling or not accepting connections yet.
  }
  await new Promise((resolve) => setTimeout(resolve, 150));
}

console.error(
  `timed out after ${timeoutMs}ms waiting for Topo Code API at ${healthUrl}`,
);
process.exit(1);
