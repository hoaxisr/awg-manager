// Сводка запросов за сутки: читается при открытии, по `firc.data` и `firc.status` и по новому отбору.
import { latest } from '$lib/utils/latest';
import { addRule, probeHost } from './autolistApi';
import { FircStore } from './fircStore.svelte';
import * as api from './journalApi';
import type { DnsStatsRes } from './journalApi';

const STEP = 50;
/** Больше `fircd` за раз не отдаёт. */
export const MOST = 500;

export class DnsStatsStore extends FircStore {
	/** Адреса устройства; пусто — все. */
	device = $state.raw<string[]>([]);
	q = $state('');
	limit = $state(STEP);
	/** `null` — ещё не прочитано. */
	res = $state.raw<DnsStatsRes | null>(null);
	/** Отказ чтения. */
	error = $state.raw<unknown>(null);
	/** Сайт, отданный на проверку. */
	probed = $state('');

	#changed: () => unknown;

	load = latest(
		() => api.getDnsStats({ device: this.device, q: this.q, limit: this.limit }),
		(res) => {
			this.res = res;
			this.error = null;
		},
		(e) => (this.error = e),
	);

	// О самих запросах `fircd` не говорит: счёт — на момент чтения.
	protected byPart = { settings: this.load };

	/** `changed` — перечитать группы: отсюда в них добавляют правила. */
	constructor(changed: () => unknown = () => {}) {
		super();
		this.#changed = changed;
	}

	/** Новый отбор — снова с первой порции. */
	filter(next: { device?: string[]; q?: string }) {
		this.device = next.device ?? this.device;
		this.q = next.q ?? this.q;
		this.limit = STEP;
		return this.load();
	}

	// Растёт окно, а не сдвиг: счётчики идут, и соседние страницы повторяли бы строки.
	more() {
		this.limit = Math.min(this.limit + STEP, MOST);
		return this.load();
	}

	addSite = (name: string, group: string, type: 'namespace' | 'domain') =>
		this.act(name, async () => {
			await addRule(group, { type, rule: name });
			await this.#changed();
		});

	probe = (name: string) =>
		this.act(name, async () => {
			this.probed = '';
			await probeHost(name);
			this.probed = name;
		});
}
