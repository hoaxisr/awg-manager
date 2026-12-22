import { writable } from 'svelte/store';
import { notificationCenter } from './notificationCenter';

export type NotificationType = 'success' | 'error' | 'info' | 'warning';

/** Ссылка или действие; действие живёт, пока показано уведомление. */
export type NotificationAction = { label: string; href: string } | { label: string; onclick: () => void };

export interface Notification {
	id: string;
	type: NotificationType;
	message: string;
	duration?: number;
	action?: NotificationAction;
	/** Технический текст под «Подробности». */
	details?: string;
}

interface AddOptions {
	duration?: number;
	action?: NotificationAction;
	details?: string;
}

function createNotificationStore() {
	const { subscribe, update } = writable<Notification[]>([]);

	let counter = 0;

	function add(type: NotificationType, message: string, opts: AddOptions = {}) {
		const id = `notification-${++counter}`;
		const notification: Notification = {
			id,
			type,
			message,
			duration: opts.duration,
			action: opts.action,
			details: opts.details,
		};

		update((n) => [...n, notification]);

		const dur = opts.duration ?? 5000;
		if (dur > 0) {
			setTimeout(() => remove(id), dur);
		}

		if (type === 'error' || type === 'warning') {
			// Центр хранится в localStorage: функцию туда не записать, остаётся ссылка.
			const action = opts.action && 'href' in opts.action ? opts.action : undefined;
			notificationCenter.record({ type, message, action, details: opts.details, ts: Date.now() });
		}

		return id;
	}

	function remove(id: string) {
		update((n) => n.filter((notification) => notification.id !== id));
	}

	function clearAll() {
		update(() => []);
	}

	// Backwards-compatible API: callers may pass either a number (legacy
	// duration-only) or an options object {duration, action}.
	function shorthand(type: NotificationType, defaultDur: number) {
		return (message: string, opts?: number | AddOptions) => {
			if (typeof opts === 'number') {
				return add(type, message, { duration: opts });
			}
			return add(type, message, { duration: defaultDur, ...opts });
		};
	}

	return {
		subscribe,
		success: shorthand('success', 5000),
		error: shorthand('error', 10000),
		info: shorthand('info', 5000),
		warning: shorthand('warning', 8000),
		remove,
		clearAll,
	};
}

export const notifications = createNotificationStore();
