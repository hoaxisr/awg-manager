/** Правка списка. Применяется повторно к уже изменённому — дублей давать не должна. */
type ChipEdit<T> = (list: T[]) => T[];

/**
 * Список, каждая правка которого сохраняется сразу. На экране — сохранённое
 * плюс правки, ещё не дошедшие до сервера. Уходят они по одной, каждая поверх
 * того, что записалось: отказ убирает только свою правку, а закончившаяся
 * раньше не прячет более позднюю.
 */
export function createChipEdits<T>(read: () => T[], save: (next: T[]) => Promise<boolean>) {
  let saved = $derived(read());
  let edits = $state.raw<ChipEdit<T>[]>([]);
  const list = $derived(edits.reduce((acc, edit) => edit(acc), saved));

  async function apply(edit: ChipEdit<T>): Promise<void> {
    edits = [...edits, edit];
    // Предыдущая ещё сохраняется — до этой дойдёт её цикл.
    if (edits.length > 1) return;
    while (edits.length > 0) {
      const next = edits[0](saved);
      if (await save(next)) saved = next;
      edits = edits.slice(1);
    }
  }

  return {
    get list() {
      return list;
    },
    apply,
  };
}
