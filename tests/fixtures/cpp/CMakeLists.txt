cmake_minimum_required(VERSION 3.16)
project(queue_example LANGUAGES CXX)
add_library(example queue/queue.cpp app/usage.cpp)
