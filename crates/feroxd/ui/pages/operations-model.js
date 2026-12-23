// What is under way, as the server lists it: [{id, kind, user, title, progress, cancellable}].

/** How many operations each account has (the system's own are under the empty name). */
export function countByUser(list) {
  const counts = new Map();
  for (const op of list) counts.set(op.user, (counts.get(op.user) || 0) + 1);
  return counts;
}

/** The operations of one account (null: all of them), and how many of those can be stopped. */
export function pick(list, user) {
  const shown = user === null ? list : list.filter((op) => op.user === user);
  return { shown, stoppable: shown.filter((op) => op.cancellable).length };
}
