module mqtt_first_receipt {
  // A and B have one key and different counts. A and C have different keys
  // and the same count. Each accepted event has one independently fenced effect.
  var state: { phase: str, frame: str, reply: str, events: int, effects: int }

  action init(frame: str): bool = state' = {
    phase: "initial", frame: frame, reply: "pending", events: 0, effects: 0,
  }
  action initExact = init("A")
  action initConflict = init("B")
  action initDistinct = init("C")

  action park = all {
    state.phase == "initial",
    state.frame != "C",
    state' = state.with("phase", "first_parked"),
  }
  action waitForFirst = all {
    state.phase == "first_parked",
    state' = state.with("phase", "retry_waiting"),
  }
  action resolve = all {
    state.phase == "retry_waiting",
    state' = {
      phase: "resolved", frame: state.frame,
      reply: if (state.frame == "A") "1000" else "conflict",
      events: 1, effects: 0,
    },
  }
  action complete = all {
    state.phase == "resolved",
    state' = state.with("phase", "completed").with("effects", 1),
  }
  action acceptA = all {
    state.phase == "initial",
    state.frame == "C",
    state' = { phase: "accepted", frame: "A", reply: "1000", events: 1, effects: 0 },
  }
  action acceptC = all {
    state.phase == "redelivered",
    state.frame == "A",
    state' = { phase: "accepted", frame: "C", reply: "3000", events: 2, effects: 1 },
  }
  action finishAndRetry = all {
    state.phase == "accepted",
    state' = state.with("phase", "redelivered").with("effects", state.effects + 1),
  }
  action step = any { park, waitForFirst, resolve, complete, acceptA, acceptC, finishAndRetry }
}
