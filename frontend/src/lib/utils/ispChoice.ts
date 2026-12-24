import { m } from '$lib/i18n';
import { apiErrorCode } from '$lib/api/clientCore';
import type { DropdownOption } from '$lib/components/ui';

export interface IspChoice {
	value: string;
	label: string;
}

/** Подпись подключения через туннель: бэкенд и старые записи отдают «Через <имя>», новые — само имя. */
export function viaTunnelLabel(ispInterface: string, label: string): string {
	return m.tunnels_route_via({ name: label.replace(/^Через /, '') || ispInterface.slice('tunnel:'.length) });
}

/**
 * Варианты «подключения через» вместе с сохранённым. Его может не быть в списке:
 * туннель роутера, чужой интерфейс, удалённый туннель — без него на месте выбора
 * стояло бы «— выбрать —». Место — второе, сразу за «авто»: дальше идут группы.
 */
export function withCurrentIsp(options: DropdownOption[], current: IspChoice): DropdownOption[] {
	if (options.some((o) => o.value === current.value)) return options;
	const label = current.value.startsWith('tunnel:')
		? viaTunnelLabel(current.value, current.label)
		: current.label || current.value;
	const own = { value: current.value, label };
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
		return tunnels.find((t) => `tunnel:${t.id}` === value)?.name ?? value;
	}
	return interfaces.find((i) => i.name === value)?.label || value;
}

/** Отказ в подключении через туннель по коду; прочие коды — undefined. */
function tunnelChainErrorText(code: string | undefined): string | undefined {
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

/** Отказ для notifyFailure: известный — словами панели, прочее — как есть. */
export function ispCause(e: unknown): unknown {
	const chain = tunnelChainErrorText(apiErrorCode(e));
	return chain ? new Error(chain) : e;
}
