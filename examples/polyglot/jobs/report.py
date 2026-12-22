def format_report(jobs):
    """Summarize the jobs that are still pending."""
    return f"{sum(not job.finished for job in jobs)} pending"
