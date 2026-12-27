// Импортировать первым: в jsdom нет matchMedia и ResizeObserver, а тема читает
// первое при запуске.
Object.defineProperty(window, 'matchMedia', {
	configurable: true,
	value: (query: string) => ({ matches: false, media: query, addEventListener: () => {}, removeEventListener: () => {} }),
});
Object.defineProperty(window, 'ResizeObserver', {
	configurable: true,
	writable: true,
	value: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
});
