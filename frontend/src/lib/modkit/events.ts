// Вместо `$lib/api/events`: поток событий один на вкладку, его держит панель.
import { follow } from './ctx';

export const onStream = (name: string, fn: (data: unknown) => void): (() => void) => follow((ctx) => ctx.onStream(name, fn));
