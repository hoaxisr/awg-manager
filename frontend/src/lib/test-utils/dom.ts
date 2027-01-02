// Импортировать первым: в jsdom нет matchMedia, а тема читает его при
// запуске.
Object.defineProperty(window, 'matchMedia', {
	configurable: true,
	value: (query: string) => ({ matches: false, media: query, addEventListener: () => {}, removeEventListener: () => {}, addListener: () => {}, removeListener: () => {} }),
});
