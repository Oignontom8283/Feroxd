// What is wrong with the machine, from its summary: what the home page says first.

const FULL_PERCENT = 90;

export function problems(summary) {
  const degraded = (summary.raids || []).filter((r) => r.degraded > 0).map((r) => ({ kind: "raid_degraded", name: r.name }));
  const full = (summary.volumes || []).flatMap((v) => {
    const room = v.used_bytes + v.available_bytes;
    const percent = room ? Math.floor((v.used_bytes * 100) / room) : 0;
    return percent >= FULL_PERCENT ? [{ kind: "volume_full", name: v.mount_point, percent }] : [];
  });
  return [...degraded, ...full];
}
