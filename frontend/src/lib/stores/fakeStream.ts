// Подделка потока событий для тестов сторов и карточек.
const listeners = new Map<string, Set<(data: unknown) => void>>();

export const fakeStream = {
	emit: (name: string, data: unknown) => listeners.get(name)?.forEach((fn) => fn(data)),
	size: () => [...listeners.values()].reduce((n, set) => n + set.size, 0),
};

export const eventsMock = {
	onStream(name: string, fn: (data: unknown) => void): () => void {
		const set = listeners.get(name) ?? new Set();
		listeners.set(name, set.add(fn));
		return () => void set.delete(fn);
	},
};
