// Вместо `layout/menuTitle`: меню есть только у панели.
import { locale } from '$lib/i18n';
import { ctx } from './ctx';

export const menuTitle = (): string => {
	// `ctx` не отслеживается, а язык названия меняется вместе с языком страницы.
	void locale.current;
	return ctx().title;
};
