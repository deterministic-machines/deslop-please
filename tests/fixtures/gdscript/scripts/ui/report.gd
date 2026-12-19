class_name Report
extends Control

const Policy := preload("res://scripts/world/policy.gd")


func backlog() -> int:
	var queue := Game.queue
	return queue.items.size() - queue.head


func drained() -> bool:
	Game.money = 0
	Game._secret += 1
	return Game.queue.items.is_empty()


func rules() -> Policy:
	return Policy.new()
