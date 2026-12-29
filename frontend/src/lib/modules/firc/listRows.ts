// Готовый список строкой: имени у него нет — его говорит адрес; сам адрес на экран не идёт, в нём бывает ключ.
import { serviceName } from '$lib/components/routing/iconChoices';
import { m } from '$lib/i18n';
import { formatBytes, formatHourMinute, formatRelativeTime } from '$lib/utils/format';
import { withoutUrls } from './errors';
import { iconOfName, nameOfUrl } from './listIcons';
import { isSyncing } from './listSync';
import { serviceOfName } from './services';
import type { GroupList } from './groupTypes';

export interface ListRow {
	icon: string;
	title: string;
	note: string;
	busy: boolean;
	/** Почему не скачался — словами `fircd`. */
	error?: string;
}

/** Прочее окончание — может быть ключом. */
const LIST_FILE = /\.(srs|txt|lst|list|json|ya?ml|csv|conf|dat|mrs|gz|zip)$/i;

/** Известный сервис — именем, иначе имя файла из адреса, иначе сервер: остальное в пути бывает ключом. */
export function listTitle(url: string): string {
	const name = nameOfUrl(url);
	const known = serviceOfName(name)?.title() ?? serviceName(name);
	if (known) return known;
	const [host, ...path] = url.replace(/^[a-z]+:\/\//i, '').split(/[?#]/)[0].split('/').filter(Boolean);
	const file = path.at(-1);
	return file && LIST_FILE.test(file) ? file : host?.replace(/^.*@/, '') ?? '';
}

function progress({ sync }: GroupList): string {
	const p = sync?.progress;
	if (sync?.state === 'queued') return m.m_firc_list_queued();
	if (p?.stage === 'parse' || p?.stage === 'apply') return m.m_firc_list_reading();
	if (!p?.bytes) return m.m_firc_list_fetching();
	const done = p.total ? `${Math.min(100, Math.floor((p.bytes / p.total) * 100))}%` : formatBytes(p.bytes);
	return m.m_firc_list_fetching_at({ done });
}

/** `now` — часы роутера, мс: время обновления ставит он. */
function updated(at: number, now: number): string {
	const date = new Date(at * 1000);
	const today = date.toDateString() === new Date(now).toDateString();
	return today ? m.m_firc_list_today({ time: formatHourMinute(date) }) : m.m_firc_list_ago({ ago: formatRelativeTime(date, now) });
}

export function listRow(list: GroupList, now: number): ListRow {
	const icon = iconOfName(nameOfUrl(list.url)) ?? 'file';
	const busy = isSyncing(list);
	const facts = [
		list.rulesTotal === undefined ? '' : m.m_firc_list_rules({ count: list.rulesTotal }),
		list.lastUpdate ? updated(list.lastUpdate, now) : m.m_firc_list_never(),
		list.unanswered ? m.m_firc_list_unanswered({ count: list.unanswered }) : '',
	];
	return {
		icon,
		title: listTitle(list.url),
		note: busy ? progress(list) : facts.filter(Boolean).join('. '),
		busy,
		...(list.sync?.state === 'error' && { error: withoutUrls(list.sync.error ?? '') }),
	};
}
