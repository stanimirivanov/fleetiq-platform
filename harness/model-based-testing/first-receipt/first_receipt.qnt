module first_receipt {
  var state: { phase: str, retry: str, first_result: str, retry_result: str, receipt: str }

  action init(retry: str): bool = state' = {
    phase: "initial",
    retry: retry,
    first_result: "pending",
    retry_result: "pending",
    receipt: "absent",
  }

  action initExact = init("exact")
  action initConflict = init("conflict")

  action holdFirst = all {
    state.phase == "initial",
    state' = state.with("phase", "first_parked"),
  }

  action waitForFirst = all {
    state.phase == "first_parked",
    state' = state.with("phase", "retry_waiting"),
  }

  action commitFirst = all {
    state.phase == "retry_waiting",
    state' = {
      phase: "committed",
      retry: state.retry,
      first_result: "appended",
      retry_result: if (state.retry == "exact") "already_present" else "identity_collision",
      receipt: "original_at_1000_ms",
    },
  }

  action step = any { holdFirst, waitForFirst, commitFirst }
}
