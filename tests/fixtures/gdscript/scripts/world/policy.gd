extends Node


func admit(queue: RunQueue, task: int) -> void:
	if queue.full():
		return
	queue.items.append(task)


func next(queue: RunQueue) -> int:
	var task := queue.items[queue.head]
	queue.head += 1
	Game.money -= 1
	return task


func show(report: Report) -> int:
	return report.backlog()
