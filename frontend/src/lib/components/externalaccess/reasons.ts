// Причины ядро шлёт строками, без кодов: узнаём их и берём тексты интерфейса
// (module/ports.rs, module/publications.rs). Незнакомая — как прислана.
import { m } from '$lib/i18n';

export function portReason(reason: string): string {
	if (reason === 'порт слушает другой процесс') return m.extaccess_reason_busy();
	if (reason === 'правила больше нет в настройках роутера') return m.extaccess_reason_gone();
	return reason;
}

export function publicationReason(name: string, reason: string): string {
	if (reason === 'имя занято записью роутера') return m.extaccess_reason_foreign({ name });
	return reason;
}
