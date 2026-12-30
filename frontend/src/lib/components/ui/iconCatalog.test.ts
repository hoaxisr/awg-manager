import { describe, expect, it } from 'vitest';
import { catalogLabel, catalogUrl, isBlack } from './iconCatalog';

// Имена и адреса — из интерфейса FIRC (`iconUrl`): разойдёмся — выбранное здесь там не покажут.
const PINNED: [name: string, end: string, label: string][] = [
	['Netflix_Letter', 'Qure@b16b260625f873266f6a6a9b88710132774997b8/IconSet/Color/Netflix_Letter.png', 'Netflix_Letter'],
	['iQIYI&bilibili', '/IconSet/Color/iQIYI%26bilibili.png', 'iQIYI&bilibili'],
	['orz3.Alpha!12306', 'Orz-3/mini/0e2bab71d8dbe512db9b5e7a9000a5661dd0e327/Alpha/12306.png', '12306'],
	['blackmatrix7.matrix!apple', 'icon/matrix/apple.jpg', 'apple'],
	['dashboard.svg!home-assistant', 'dashboard-icons/a3b1928ca23eb004d33577c7473474aeb0d58bef/svg/home-assistant.svg', 'home-assistant'],
	['simpleicons.netflix', 'simple-icons/7dad6e38d8e8b8081e75d0a6d9a245e4d3f3e097/icons/netflix.svg', 'netflix'],
	['lucide.house', 'lucide/a0a9aa6f81ba6d9edce3d93eef9ca1326d24b3a0/icons/house.svg', 'house'],
];

describe('icon catalog', () => {
	it.each(PINNED)('%s', (name, end, label) => {
		expect(catalogUrl(name)?.endsWith(end), catalogUrl(name)).toBe(true);
		expect(catalogLabel(name)).toBe(label);
	});

	// Мутация: любая из проверок имени снята → красный.
	it('a name that is not of the catalog has no address', () => {
		const bad = ['', 'a b', '../x', '..', 'a'.repeat(65), 'dashboard.', 'dashboard.svg', 'dashboard.svg!', 'dashboard.svg!..', 'dashboard.gif!a', 'lucide.a!b', 'orz3.constructor!a'];
		expect(bad.filter((x) => catalogUrl(x) !== undefined)).toEqual([]);
	});

	it('knows the black ones', () => {
		expect(['simpleicons.x', 'lucide.x', 'blackmatrix7.dark!x', 'blackmatrix7.qure!x', 'X'].map(isBlack)).toEqual([true, true, true, false, false]);
	});
});
