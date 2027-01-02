// Вместо `$lib/stores/notifications`: показывает и хранит уведомления панель.
import type { NotificationAction, NotificationType } from '../stores/notifications';
import { ctx } from './ctx';

interface Options {
	duration?: number;
	details?: string;
	action?: NotificationAction;
}

const say = (kind: NotificationType) => (message: string, { action, ...rest }: Options = {}) =>
	ctx().notify(kind, message, { ...rest, action: action && ('href' in action ? action : { label: action.label, onClick: action.onclick }) });

export const notifications = { success: say('success'), error: say('error'), info: say('info'), warning: say('warning') };
