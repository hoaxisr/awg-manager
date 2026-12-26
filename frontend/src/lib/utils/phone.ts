import { MediaQuery } from 'svelte/reactivity';

/** Телефонная раскладка. Тот же порог стоит в CSS: медиа-запрос константу не импортирует.
 *  Функция, а не готовый объект: matchMedia читается при создании, а не при импорте. */
export const phoneQuery = () => new MediaQuery('max-width: 760px');

/** Палец: экранная клавиатура есть и у планшета, и у телефона набок. */
export const touchQuery = () => new MediaQuery('pointer: coarse');
