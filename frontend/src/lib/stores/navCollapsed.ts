import { createPersistedFlag } from './persisted';

/** Боковое меню свёрнуто до иконок разделов. По умолчанию развёрнуто. */
const store = createPersistedFlag('awg-manager-nav-collapsed', false);

export const navCollapsed = {
	subscribe: store.subscribe,
	init: store.init,
	set: store.set,
};
