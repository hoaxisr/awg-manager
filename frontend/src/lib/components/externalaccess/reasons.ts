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

export function panelReason(name: string, reason: string): string {
	return reason === FOREIGN ? m.extaccess_panel_reason_foreign({ name }) : sentence(reason);
}

export function publicationReason(name: string, reason: string): string {
	if (reason === FOREIGN) return m.extaccess_reason_foreign({ name });
	return sentence(reason);
}
