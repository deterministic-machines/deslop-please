class_name RunQueue
extends RefCounted
## A bounded queue of task ids.

const Ring := preload("res://scripts/core/ring.gd")

var items: Array[int] = []
var head := 0
var _limit: int
var _ring := Ring.new()


func _init(limit: int) -> void:
	_limit = limit


func full() -> bool:
	return items.size() - head >= _limit


func push(task: int) -> void:
	_ring.push(task)
