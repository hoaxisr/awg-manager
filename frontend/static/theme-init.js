// Режим темы до первой отрисовки (без вспышки); полная логика — lib/stores/theme.ts.
(() => {
	let mode = 'light';
	try {
		localStorage.removeItem('awg-manager-dynamic-favicon');
		const p = localStorage.getItem('awg-manager-theme');
		mode = p === 'light' || p === 'dark' ? p : matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
	} catch {
		/* режим по умолчанию */
	}
	document.documentElement.setAttribute('data-theme', mode);
})();
