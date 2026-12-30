/** Чтение, у которого ответ раннего запроса не побеждает: такой вызов дожидается последнего. */
export function latest<T, A extends unknown[] = []>(
	ask: (...args: A) => Promise<T>,
	done: (value: T) => void,
	failed: (e: unknown) => void,
): (...args: A) => Promise<void> {
	let asked = 0;
	let last: Promise<void>;
	return (...args) => {
		const my = ++asked;
		last = (async () => {
			let settle: () => void;
			try {
				const value = await ask(...args);
				settle = () => done(value);
			} catch (e) {
				settle = () => failed(e);
			}
			if (my !== asked) return last;
			settle();
		})();
		return last;
	};
}
