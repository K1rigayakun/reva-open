"""Conservative recovery of clipped speech at turn boundaries from mono audio."""
import numpy as np


def recover_turns(mono, turns, reach=0.82):
    if not turns or mono.ndim != 1 or len(mono) < 320:
        return turns
    # 20 ms bins. Do not separate or inspect input channels in this stage.
    size = 320
    count = len(mono) // size
    frames = mono[:count * size].reshape(count, size)
    power = np.einsum("ij,ij->i", frames, frames) / size
    floor = np.clip(np.quantile(power, 0.10) * 5, 2e-6, 8e-6)
    active = power >= floor
    # Bridge at most 100 ms of low energy. Never extend across a long silence.
    gap = count + 1
    at = np.arange(count)
    silence = np.maximum.accumulate(np.where(active, at, -gap))
    upcoming = np.minimum.accumulate(np.where(active, at, gap)[::-1])[::-1]
    barrier = (~active) & (upcoming - silence > 6)
    owner = np.full(count, -1, dtype=np.int32)
    for s in turns:
        lo = max(0, round(s["start"] * 50))
        hi = min(count, round(s["end"] * 50))
        span = owner[lo:hi]
        span[:] = np.where((span == -1) | (span == s["speaker"]), s["speaker"], -2)
    edge = (owner != -1) | barrier
    left = np.maximum.accumulate(np.where(edge, at, -gap))
    right = np.minimum.accumulate(np.where(edge, at, gap)[::-1])[::-1]
    ll = owner[left.clip(0, count - 1)]
    rr = owner[right.clip(0, count - 1)]
    dl = np.where((left >= 0) & (ll >= 0), at-left, gap)
    dr = np.where((right < count) & (rr >= 0), right-at, gap)
    # Never borrow a label across uncertain boundaries or known overlap.
    ambiguous = (ll != rr) & (np.abs(dl-dr) < 4)
    add = ((owner == -1) & active & ~ambiguous &
           (np.minimum(dl, dr) <= min(count, round(reach * 50))))
    candidates = np.where(add, np.where(dl <= dr, ll, rr), -1)
    boundaries = np.flatnonzero(np.diff(np.r_[-1, candidates, -1]))
    extras = []
    for i, j in zip(boundaries, boundaries[1:]):
        if candidates[i] < 0 or j-i < 2:
            continue
        extras.append(dict(start=float(i)/50, end=float(j)/50,
                           speaker=int(candidates[i]), estimated=True))
    return sorted([*turns, *extras], key=lambda r: r['start'])
