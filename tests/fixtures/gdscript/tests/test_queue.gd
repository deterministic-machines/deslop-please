extends Node


func test_full() -> void:
	var started := Time.get_ticks_msec()
	var queue := RunQueue.new(1)
	queue.items.append(1)
	assert(queue.full())
	assert(Time.get_ticks_msec() >= started)
