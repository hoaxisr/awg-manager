import { m, uiText, type UiText } from '$lib/i18n';

// Отказы с кодом: текст берём из каталога строк отложенным вызовом, чтобы он
// следовал за сменой языка (#964). DETOUR_* — подключение через другой выход.
const byCode: Record<string, (data?: Record<string, string>) => string> = {
	NO_SPACE: () => m.singbox_error_no_space(),
	DETOUR_TARGET_INVALID: () => m.singbox_detour_target_invalid(),
	DETOUR_CYCLE: () => m.singbox_detour_cycle(),
	DETOUR_WITH_BIND: () => m.singbox_detour_with_bind(),
	DETOUR_TARGET_MISSING: (data) => m.singbox_detour_target_missing({ name: data?.name ?? '', target: data?.target ?? '' }),
};

export function singboxErrorText(e: unknown): UiText {
	const body = (e as { body?: { code?: string; data?: Record<string, string> } })?.body;
	const text = byCode[body?.code ?? ''];
	if (text) return () => text(body?.data);
	return e instanceof Error ? e.message : String(e);
}

// Для строковых полей ошибки: не-Error получает текст самой операции.
export function singboxErrorMessage(e: unknown, fallback: () => string): string {
	return e instanceof Error ? uiText(singboxErrorText(e)) : fallback();
}
