plumo.statusBar({
  "type": "row",
  "gap": 8,
  "children": [
    { "type": "progress", "value": "{{progress}}", "label": "{{words}} / {{goal}}" },
    { "type": "badge", "text": "~{{reading_minutes}} min", "tone": "{{goal_tone}}" }
  ]
});
