// Запросы модуля awgserver — через общий транспорт ядра: 401 обрабатывает оболочка (MODULES.md §6).
import { apiFor } from '$lib/api/core';

export const api = apiFor('awgserver');
