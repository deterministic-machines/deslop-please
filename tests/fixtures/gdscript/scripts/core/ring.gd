extends RefCounted

var count := 0


func push(task: int) -> void:
	count += task
