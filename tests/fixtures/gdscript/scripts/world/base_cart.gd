class_name BaseCart
extends Node3D

var load_kg := 0.0


func add(kg: float) -> void:
	load_kg += kg
