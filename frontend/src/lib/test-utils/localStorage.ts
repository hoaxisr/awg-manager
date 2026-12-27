/** `localStorage` в памяти: ставить через `vi.stubGlobal('localStorage', …)`. */
export function createLocalStorageMock(): Storage {
	const data = new Map<string, string>();
	return {
		get length() {
			return data.size;
		},
		clear: () => data.clear(),
		getItem: (k: string) => data.get(k) ?? null,
		key: (i: number) => Array.from(data.keys())[i] ?? null,
		removeItem: (k: string) => {
			data.delete(k);
		},
		setItem: (k: string, v: string) => {
			data.set(k, v);
		},
	};
}
