// Отдельно от PageHeader: в бандле компонента название страницы говорит панель (lib/modkit/menuTitle.ts).
import { fromStore } from 'svelte/store';
import { page } from '$app/stores';
import { locale } from '$lib/i18n';
import { modules } from '$lib/stores/modules';
import { NAV_SECTIONS, buildMenu, navTitle } from './navMenu';

const rows = fromStore(modules);
const place = fromStore(page);

/** Название пункта меню, которому принадлежит адрес; вне меню — пусто. */
export const menuTitle = (): string => navTitle(buildMenu(NAV_SECTIONS, rows.current.data ?? [], locale.current), place.current.url);
