// Куда можно отправить из настроек Shoes: выбор правила, с тем, что в них уже есть.
import { exitChoices, ownMember, type Choice } from '$lib/components/routing/shoesTargets';
import type { CoreTunnel, Model, Target } from './api';
import { tunnelIds } from './view';

export { choiceName, inSections, targetKey, withProxies, type Choice } from '$lib/components/routing/shoesTargets';

/** Куда можно отправить. Выбранный туннель, подключение или прокси остаётся среди вариантов, даже если удалён. */
export function targetChoices(model: Model, tunnels: CoreTunnel[] | null, target: Target): Choice[] {
	return [
		{ target: 'direct', kind: 'direct', id: 'direct' },
		{ target: 'block', kind: 'block', id: 'block' },
		...exitChoices(model.groups, tunnelIds(model, tunnels, [ownMember(target) ?? []].flat())),
	];
}
