package com.example.cli;

import com.example.service.Application;

public class Cli {
    public static void push(Application app) {
        app.items().add("cli");
    }
}
