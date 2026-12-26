/** Зовёт `fn`, когда пользователь вернулся на вкладку. Возвращает отписку. */
export function onTabVisible(fn: () => void): () => void {
	const listener = () => {
		if (document.visibilityState === 'visible') fn();
	};
	document.addEventListener('visibilitychange', listener);
	return () => document.removeEventListener('visibilitychange', listener);
}
