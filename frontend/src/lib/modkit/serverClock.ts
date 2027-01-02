// Вместо `$lib/utils/serverClock`: часы роутера сверяет по ответам панель.
import { ctx } from './ctx';

export const serverNow = (now = Date.now()): number => now + ctx().now() - Date.now();
