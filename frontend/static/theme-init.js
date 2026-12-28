// Режим темы до первой отрисовки (без вспышки); полная логика — lib/stores/theme.ts.
(() => {
	let mode = 'light';
	try {
		const p = localStorage.getItem('awgm-theme');
		mode = p === 'light' || p === 'dark' ? p : matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
	} catch {
		/* режим по умолчанию */
	}
	document.documentElement.setAttribute('data-theme', mode);
})();
