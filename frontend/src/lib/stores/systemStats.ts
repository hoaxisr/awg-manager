// systemStats — загрузка CPU и память из SSE-события `system:stats`
// (internal/sysstats, раз в 3 с, пока открыта панель). null до первого события.
import { writable } from 'svelte/store';
import type { SystemStats } from '$lib/types';

export const systemStats = writable<SystemStats | null>(null);

// Первое событие после старта или простоя приходит без CPU (нужна разница
// двух чтений) — держим прошлое число, чтобы карточка не мигала «—».
export function applySystemStats(s: SystemStats): void {
	systemStats.update((prev) => ({ ...s, cpuPercent: s.cpuPercent ?? prev?.cpuPercent }));
}
