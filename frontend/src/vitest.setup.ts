// Скомпилированный словарь Paraglide весит несколько МБ, и его первая
// трансформация на холодном кеше vitest занимает секунды. Тесты, которые
// импортируют модули внутри теста после vi.resetModules(), иначе упирались бы
// в 5-секундный лимит. Импорт здесь прогревает трансформацию до запуска
// тестов файла — повторные импорты берут её из кеша.
import '$lib/i18n';

// Сторы темы при импорте обращаются к matchMedia — в jsdom его нет.
window.matchMedia ??= ((query: string) => ({
	matches: false,
	media: query,
	addEventListener: () => {},
	removeEventListener: () => {},
	addListener: () => {},
	removeListener: () => {},
})) as typeof window.matchMedia;
