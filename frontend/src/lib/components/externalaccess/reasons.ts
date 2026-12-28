// Причины ядро шлёт строками, без кодов: узнаём их и берём тексты интерфейса
// (module/ports.rs, module/publications.rs). Незнакомая — как прислана, но предложением.
import { m } from '$lib/i18n';

const FOREIGN = 'имя занято записью роутера';

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1) + (/[.!?…]$/.test(s) ? '' : '.');

export function portReason(reason: string): string {
	if (reason === 'порт слушает другой процесс') return m.extaccess_reason_busy();
	if (reason === 'правила больше нет в настройках роутера') return m.extaccess_reason_gone();
	return sentence(reason);
}

const nameReason = (foreign: (of: { name: string }) => string) => (name: string, reason: string) =>
	reason === FOREIGN ? foreign({ name }) : sentence(reason);

export const panelReason = nameReason(m.extaccess_panel_reason_foreign);
export const publicationReason = nameReason(m.extaccess_reason_foreign);
