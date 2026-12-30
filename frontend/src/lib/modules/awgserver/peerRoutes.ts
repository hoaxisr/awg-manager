// «Что клиент пускает через роутер» (B42): весь трафик, готовые списки модуля или свой.
import type { PeerOptions } from './types';

export type Routes = 'all' | 'home' | 'except' | 'own';

const PRESETS = { home: 'homeOnly', except: 'allButHome' } as const;

export const isPreset = (routes: Routes): routes is keyof typeof PRESETS => routes === 'home' || routes === 'except';

export const presetList = (routes: keyof typeof PRESETS, options: PeerOptions): string[] => options[PRESETS[routes]];

/** Порядок сетей роли не играет. */
export const sameNets = (a: string[], b: string[]): boolean => a.length === b.length && a.every((net) => b.includes(net));

/** Каким пунктом показать сохранённый список. */
export function routesOf(list: string[], options?: PeerOptions): Routes {
	if (!list.length) return 'all';
	if (options && sameNets(list, options.homeOnly)) return 'home';
	if (options && sameNets(list, options.allButHome)) return 'except';
	return 'own';
}
