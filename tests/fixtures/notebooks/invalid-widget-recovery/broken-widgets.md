---
time:
  live_span: 1h
---

# Invalid widget recovery demo

# Incident investigation

The document and this context should survive even when the agent writes malformed widget definitions.

```dd-widget
{
  "id": "widget-a",
  "definition": {
    "type": "timeseries",
    "requests": "avg:system.cpu.user{*}"
  },
  "graph_size": "m"
}
```

```dd-widget
{
  "id": "widget-b",
  "definition": {
    "type": "timeseries",
    "requests": "avg:system.mem.used{*}"
  },
  "graph_size": "m"
}
```

```dd-widget
{
  "id": "widget-c",
  "definition": {
    "type": "timeseries",
    "requests": "avg:system.load.1{*}"
  },
  "graph_size": "m"
}
```

## Next steps

Repair each widget by its ID. This paragraph should remain unchanged.
