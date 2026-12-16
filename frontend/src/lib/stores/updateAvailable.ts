// Есть ли обновление панели: пишет +layout (свой updateInfo), читает «Обзор» —
// чтобы признак не запрашивался второй раз.
import { writable } from 'svelte/store';

export const updateAvailable = writable(false);
