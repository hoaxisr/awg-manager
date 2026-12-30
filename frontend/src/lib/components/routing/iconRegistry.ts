// Имена каталога значков: `iconRegistry.json` — `tools/icon-registry/v1.json` из репозитория FIRC. Он едет с панелью отдельным
// файлом и читается по первому поиску: с чужих сайтов CSP панели пускает только картинки.
import { catalogLabel, catalogUrl } from '$lib/components/ui/iconCatalog';
import { isIcon } from '$lib/components/ui/entityIcons';

/** Имена, у которых есть адрес; что рисует сама панель — среди её значков, второй раз не нужно. */
export async function loadRegistry(): Promise<string[]> {
	const { default: names } = await import('./iconRegistry.json');
	return names.filter((name) => catalogUrl(name) !== undefined && !isIcon(name));
}

const plain = (text: string) => text.toLowerCase().replace(/[\s_-]+/g, '');

/** Что подходит под слово: сначала те, чьё имя с него начинается. */
export function findInRegistry(names: string[], search: string): string[] {
	const word = plain(search);
	const found = names.flatMap((name) => {
		const at = plain(catalogLabel(name)).indexOf(word);
		return at < 0 ? [] : [{ name, first: at === 0 }];
	});
	return [...found.filter((x) => x.first), ...found.filter((x) => !x.first)].map((x) => x.name);
}
