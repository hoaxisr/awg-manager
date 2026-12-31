import { m, type UiText } from '$lib/i18n';

// Отказы с кодом: текст берём из каталога строк отложенным вызовом, чтобы он
// следовал за сменой языка (#964). DETOUR_* — подключение через другой выход.
const byCode: Record<string, () => string> = {
	NO_SPACE: () => m.singbox_error_no_space(),
	DETOUR_TARGET_INVALID: () => m.singbox_detour_target_invalid(),
	DETOUR_CYCLE: () => m.singbox_detour_cycle(),
	DETOUR_WITH_BIND: () => m.singbox_detour_with_bind(),
};

export function singboxErrorText(e: unknown): UiText {
	const code = (e as { body?: { code?: string } })?.body?.code;
	return byCode[code ?? ''] ?? (e instanceof Error ? e.message : String(e));
}
