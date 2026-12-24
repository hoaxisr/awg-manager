/** Serializes async read-modify-write updates to prevent lost writes. */
export function createMutationLock() {
	let chain: Promise<unknown> = Promise.resolve();

	return function withLock<T>(fn: () => Promise<T>): Promise<T> {
		const run = chain.then(fn, fn);
		chain = run.then(
			() => undefined,
			() => undefined,
		);
		return run;
	};
}
