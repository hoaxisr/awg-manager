// Перетаскивание на pointer events — копия mt-c src/frontend/src/lib/dnd/
// (коммит 235a0211). НЕ из lib/firc-ui/: там старая копия под синхронизацией.
// Изменено: классы и data-атрибуты с префиксом awgm- (awgm-dnd-dragging и
// data-awgm-dnd-scope на <html>, awgm-dnd-origin/-slot/-chip*, data-awgm-droppable),
// чтобы не столкнуться со стилями firc-ui; any → unknown (eslint);
// MAX_SLOT 120 → 240 под высоту карточек «Обзора»; вложенные цели — выигрывает
// самая внутренняя; опция droppable inside — слот последним ребёнком цели
// (колонка как цель «в конец»); стиль кода — табы и одинарные кавычки;
// слот между строками таблицы — тоже строка.
// Стили — lib/styles/dnd.css.
export { draggable, type Chip, type DraggableOptions } from './draggable';
export { droppable, type DroppableOptions, type Edge } from './droppable';
export { dnd_state } from './dnd.svelte';
// Своё, в mt-c его нет.
export { dropPlace } from './dropPlace';
