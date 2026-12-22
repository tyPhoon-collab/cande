from dataclasses import dataclass

@dataclass
class Job:
    name: str
    finished: bool

JOBS = [Job("Build", True), Job("Review", False)]
