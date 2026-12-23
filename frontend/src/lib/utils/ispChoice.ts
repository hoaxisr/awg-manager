import { m } from '$lib/i18n';
import { apiErrorCode } from '$lib/api/clientCore';
import type { DropdownOption } from '$lib/components/ui';
import { errorMessage } from './errorMessage';

export interface IspChoice {
	value: string;
	label: string;
}

/**
 * Варианты «подключения через» вместе с сохранённым. Его может не быть в списке:
 * туннель роутера, чужой интерфейс, удалённый туннель — без него на месте выбора
 * стояло бы «— выбрать —». Место — второе, сразу за «авто»: дальше идут группы.
 */
export function withCurrentIsp(options: DropdownOption[], current: IspChoice): DropdownOption[] {
	if (options.some((o) => o.value === current.value)) return options;
	const own = { value: current.value, label: current.label || current.value };
	return [...options.slice(0, 1), own, ...options.slice(1)];
}

/** Подпись, которую сохраняем вместе с выбором. Выбрали то же самое — она прежняя. */
export function ispLabelToSave(
	value: string,
	current: IspChoice,
	tunnels: { id: string; name: string }[],
	interfaces: { name: string; label: string }[],
): string {
	if (value === current.value) return current.label;
	if (value === 'auto' || value === '') return '';
	if (value.startsWith('tunnel:')) {
		const target = tunnels.find((t) => `tunnel:${t.id}` === value);
		return target ? `Через ${target.name}` : value;
	}
	return interfaces.find((i) => i.name === value)?.label || value;
}

/** Отказ в подключении через туннель по коду; прочие коды — undefined. */
export function tunnelChainErrorText(code: string | undefined): string | undefined {
	switch (code) {
		case 'TUNNEL_CHAIN_CYCLE':
			return m.tunnel_detail_isp_cycle();
		case 'TUNNEL_CHAIN_PARENT_NOT_FOUND':
			return m.tunnel_detail_isp_parent_not_found();
		case 'TUNNEL_CHAIN_UNSUPPORTED':
			return m.tunnel_detail_isp_chain_unsupported();
		default:
			return undefined;
	}
}

/** Почему подключение не сохранилось: известный отказ — по коду, прочее — текстом сервера. */
export function ispSaveErrorText(e: unknown): string {
	return tunnelChainErrorText(apiErrorCode(e)) ?? errorMessage(e);
}
